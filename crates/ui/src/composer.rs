use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AnyTooltip, App, BorderStyle, Bounds, ClipboardEntry, ClipboardItem, Context, CursorStyle,
    DispatchPhase, ElementInputHandler, Entity, EntityInputHandler, EventEmitter, FocusHandle,
    Focusable, GlobalElementId, KeyBinding, KeyDownEvent, KeyUpEvent, Keystroke, LayoutId,
    ModifiersChangedEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit,
    PaintQuad, PathPromptOptions, Pixels, Point, Role, ScrollWheelEvent, SharedString, Style,
    StyledImage as _, Subscription, Task, TextRun, TextStyle, UTF16Selection, UnderlineStyle,
    Window, WrappedLine, actions, div, fill, img, point, prelude::*, px, quad, relative, size,
};
use unicode_segmentation::UnicodeSegmentation;

use space_doc::{MessagePart, MessageRole, SessionCommandPayload, SessionMessageEntry};
use space_proto::{
    FileSearchMatch, HarnessId, RunRequest, SandboxLevel, SlashCommand, UserInputAnswer,
    UserInputQuestion, capabilities,
};
use space_rpc::{RpcError, methods};

use crate::appshots::{self, CapturedAppshot};
use crate::attachments::{self, StagedAttachment};
use crate::composer_markdown::{self, in_code};
use crate::motion;
use crate::notice::{NoticeChipIcon, notice_chip};
use crate::pickers::Pickers;
use crate::settings::{ComposerSendBehavior, platform_combo};
use crate::state::{AppState, Indicator};
use crate::theme::Theme;

mod chip;
pub use chip::ChipKind;
use chip::*;
pub(crate) use chip::{
    CHIP_PAD_FAMILY, ChipIcon, chip_icon, chip_pad_ranges, chip_text, paint_chip,
    text_chip_label_offset,
};

pub const TEXTAREA_PAD_V: f32 = 20.0;

pub const TEXTAREA_MIN: f32 = 76.0;
pub const TEXTAREA_MAX: f32 = 260.0;

const ACTIONS_BOTTOM_PAD: f32 = 8.0;
pub const ACTIONS_ROW_HEIGHT: f32 = 2.0 + 32.0 + ACTIONS_BOTTOM_PAD;

pub const PILL_BORDER_V: f32 = 2.0;

pub(crate) const COMPOSER_RADIUS: f32 = 26.0;

pub const COMPOSER_MIN_HEIGHT: f32 = TEXTAREA_MIN + ACTIONS_ROW_HEIGHT + PILL_BORDER_V;
pub const COMPOSER_MAX_HEIGHT: f32 = TEXTAREA_MAX + ACTIONS_ROW_HEIGHT + PILL_BORDER_V;

pub const COMPACT_TOTAL_HEIGHT: f32 = 49.0;

pub const COMPOSER_MAX_WIDTH: f32 = 768.0;

const QUEUE_SIDE_INSET: f32 = 16.0;

pub(crate) const QUEUE_COMPOSER_OVERLAP: f32 = 18.0;

const NEW_THREAD_SELECTOR_ROW_HEIGHT: f32 = 20.0;

pub(crate) const SESSION_FOOTER_HEIGHT: f32 = 24.0;

fn route_chrome_opacities(new_thread_chrome: f32) -> (f32, f32) {
    let new_thread = ((new_thread_chrome.clamp(0.0, 1.0) - 0.5) * 2.0).clamp(0.0, 1.0);
    let session = (((1.0 - new_thread_chrome.clamp(0.0, 1.0)) - 0.5) * 2.0).clamp(0.0, 1.0);
    (new_thread, session)
}

const COMPOSER_WIDTH_EPSILON: f32 = 0.5;

pub const MIN_COMPACT_INPUT_WIDTH: f32 = 200.0;

pub const INPUT_LINE_HEIGHT: f32 = 22.75;
pub const INPUT_TEXT_SIZE: f32 = 14.0;

const INPUT_FADE_BAND: f32 = 12.0;

pub const AUTO_ADVANCE_MS: u64 = 220;

pub const DRAG_SCROLL_FRAME_MS: u64 = 16;

pub const COLLAPSE_HYSTERESIS: f32 = 32.0;

pub const RESIZE_SETTLE_MS: u64 = 150;

pub fn composer_flip(
    expanded: bool,
    text_width: f32,
    capacity: f32,
    has_newline: bool,
    resizing: bool,
) -> bool {
    if has_newline {
        return true;
    }
    if capacity < MIN_COMPACT_INPUT_WIDTH {
        return true;
    }
    if expanded {
        resizing || text_width >= capacity - COLLAPSE_HYSTERESIS
    } else {
        text_width > capacity
    }
}

fn composer_width_changed(previous: Option<f32>, current: f32) -> bool {
    previous.is_none_or(|previous| (current - previous).abs() > COMPOSER_WIDTH_EPSILON)
}

pub const CARET_BLINK_MS: u64 = 500;

pub fn caret_visible(ms_since_activity: u64) -> bool {
    (ms_since_activity / CARET_BLINK_MS) % 2 == 0
}

pub fn input_content_height(wrapped_lines: usize) -> f32 {
    wrapped_lines.max(1) as f32 * INPUT_LINE_HEIGHT
}

pub fn composer_total_height(content_height: f32) -> f32 {
    (content_height + TEXTAREA_PAD_V).clamp(TEXTAREA_MIN, TEXTAREA_MAX)
        + ACTIONS_ROW_HEIGHT
        + PILL_BORDER_V
}

fn input_max_scroll(content_height: f32, viewport_height: f32) -> f32 {
    (content_height - viewport_height).max(0.0)
}

fn input_overflow_edges(
    content_height: f32,
    settled_height: f32,
    visible_height: f32,
    scroll_top: f32,
) -> (bool, bool) {
    if input_max_scroll(content_height, settled_height) <= 1.0 {
        return (false, false);
    }
    let max_scroll = input_max_scroll(content_height, visible_height);
    (scroll_top > 1.0, scroll_top < max_scroll - 1.0)
}

fn input_reveal_height(visible: f32, scroll: f32, line_height: f32, resizing: bool) -> f32 {
    if !resizing {
        return visible;
    }
    let row_end = ((scroll + visible + 0.001) / line_height).floor() * line_height;
    (row_end - scroll).clamp(0.0, visible)
}

fn input_scroll_offset(
    current: f32,
    delta_y: f32,
    content_height: f32,
    viewport_height: f32,
) -> f32 {
    (current - delta_y).clamp(0.0, input_max_scroll(content_height, viewport_height))
}

fn input_scroll_offset_for_cursor(
    current: f32,
    cursor_top: f32,
    cursor_height: f32,
    content_height: f32,
    viewport_height: f32,
    settled_height: Option<f32>,
) -> f32 {
    let viewport_height = settled_height.unwrap_or(viewport_height);
    let mut next = current;
    if cursor_top < next {
        next = cursor_top;
    } else if cursor_top + cursor_height > next + viewport_height {
        next = cursor_top + cursor_height - viewport_height;
    }
    next.clamp(0.0, input_max_scroll(content_height, viewport_height))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PressIntent {
    Word,
    Line,
    ExtendSelection,
    PlaceCaret,
}

fn press_intent(click_count: usize, shift: bool) -> PressIntent {
    if click_count >= 3 {
        PressIntent::Line
    } else if click_count == 2 {
        PressIntent::Word
    } else if shift {
        PressIntent::ExtendSelection
    } else {
        PressIntent::PlaceCaret
    }
}

fn word_range(text: &str, offset: usize) -> Range<usize> {
    let offset = offset.min(text.len());
    text.split_word_bound_indices()
        .find(|(at, word)| *at <= offset && offset < at + word.len())
        .map(|(at, word)| at..at + word.len())
        .unwrap_or(offset..offset)
}

fn input_drag_scroll_delta(
    pointer_y: f32,
    viewport_top: f32,
    viewport_bottom: f32,
    line_height: f32,
) -> f32 {
    let distance = if pointer_y < viewport_top {
        pointer_y - viewport_top
    } else if pointer_y > viewport_bottom {
        pointer_y - viewport_bottom
    } else {
        return 0.0;
    };
    distance.signum() * (distance.abs() * 0.2).clamp(1.0, line_height)
}

pub const STRIP_THUMB: f32 = 56.0;
pub const STRIP_GAP: f32 = 8.0;
pub const STRIP_PAD_TOP: f32 = 12.0;
pub const STRIP_PAD_X: f32 = 16.0;

pub fn attachment_strip_height(count: usize, inner_width: f32) -> f32 {
    if count == 0 {
        return 0.0;
    }
    let usable = (inner_width - 2.0 * STRIP_PAD_X).max(STRIP_THUMB);
    let per_row = (((usable + STRIP_GAP) / (STRIP_THUMB + STRIP_GAP)).floor() as usize).max(1);
    let rows = count.div_ceil(per_row);
    STRIP_PAD_TOP + rows as f32 * STRIP_THUMB + (rows - 1) as f32 * STRIP_GAP
}

pub fn comment_strip_height(count: usize) -> f32 {
    if count == 0 {
        return 0.0;
    }
    STRIP_PAD_TOP + crate::badges::BADGE_HEIGHT
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FlipMorph {
    pub from: f32,

    pub start_ms: f32,

    pub spec: motion::MotionSpec,
}

impl FlipMorph {
    fn collapse(from: f32, start_ms: f32) -> Self {
        Self {
            from,
            start_ms,
            spec: motion::COLLAPSE,
        }
    }

    fn new_thread_transition(from: f32, start_ms: f32) -> Self {
        Self {
            from,
            start_ms,
            spec: motion::NEW_THREAD_TRANSITION,
        }
    }

    fn raw(&self, now_ms: f32) -> f32 {
        let total = self.spec.total().as_secs_f32() * 1000.0;
        ((now_ms - self.start_ms) / total).clamp(0.0, 1.0)
    }

    pub fn progress(&self, now_ms: f32) -> f32 {
        self.spec.progress(self.raw(now_ms))
    }

    pub fn done(&self, now_ms: f32) -> bool {
        self.raw(now_ms) >= 1.0
    }

    pub fn height(&self, target: f32, now_ms: f32) -> f32 {
        motion::lerp(self.from, target, self.progress(now_ms))
    }
}

pub const CLUSTER_Y_DELTA: f32 =
    ACTIONS_BOTTOM_PAD + 16.0 + PILL_BORDER_V / 2.0 - COMPACT_TOTAL_HEIGHT / 2.0;

pub const CLUSTER_X_DELTA: f32 = 4.0;

pub const ACTION_UTILITY_GAP: f32 = 2.0;

pub const ACTION_PRIMARY_GAP: f32 = Theme::SPACE_SM;

pub fn morph_cluster_inset(expanded: bool, progress: f32) -> f32 {
    let (from, to) = if expanded {
        (8.0, 8.0 + CLUSTER_X_DELTA)
    } else {
        (8.0 + CLUSTER_X_DELTA, 8.0)
    };
    motion::lerp(from, to, progress)
}

pub fn morph_text_pad(progress: f32) -> f32 {
    motion::lerp(12.0, 16.0, progress)
}

pub fn collapse_text_glide(from: f32, progress: f32) -> f32 {
    (from - 53.0).max(0.0) * (1.0 - progress)
}

pub fn morph_cluster_dy(progress: f32) -> f32 {
    CLUSTER_Y_DELTA * (1.0 - progress)
}

pub const ROUTE_SNAP_MS: u64 = 250;

pub fn flip_morph_step(
    morph: Option<FlipMorph>,
    mode_changed: bool,
    last_height: f32,
    now_ms: f32,
    reduced_motion: bool,
    route_snap: bool,
) -> Option<FlipMorph> {
    if route_snap || reduced_motion {
        return None;
    }
    if !mode_changed {
        return morph.filter(|m| !m.done(now_ms));
    }
    if reduced_motion || last_height <= 0.0 {
        return None;
    }
    Some(FlipMorph::collapse(last_height, now_ms))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendButtonMode {
    Send,

    Queue,

    Stop,
}

#[derive(Default)]
struct AttachmentDraft {
    next: u32,

    unstaged: Vec<StagedAttachment>,
}

struct AttachmentRow {
    index: u32,
    label: String,

    image: Option<std::sync::Arc<gpui::Image>>,
}

pub fn composer_has_content(text: &str, attachments: usize, comments: usize) -> bool {
    !text.trim().is_empty() || attachments > 0 || comments > 0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ModifiedSubmitTarget {
    SubmitContent,
    ActivateLatestQueued,
}

fn modified_submit_target(has_content: bool) -> ModifiedSubmitTarget {
    if has_content {
        ModifiedSubmitTarget::SubmitContent
    } else {
        ModifiedSubmitTarget::ActivateLatestQueued
    }
}

pub const APPSHOT_TILE_MIN_WIDTH: f32 = 96.0;
pub const APPSHOT_IMAGE_INSET: f32 = 12.0;
pub const APPSHOT_PREVIEW_HEIGHT: f32 = 148.0;
pub const APPSHOT_IMAGE_MAX_WIDTH: f32 = 320.0;
pub const APPSHOT_IMAGE_MAX_HEIGHT: f32 = 132.0;
pub const APPSHOT_TILE_HEIGHT: f32 = 192.0;

pub fn appshot_contained_size(dimensions: Option<(u32, u32)>, max_width: f32) -> (f32, f32) {
    let max_width = if max_width.is_finite() {
        max_width.clamp(1.0, APPSHOT_IMAGE_MAX_WIDTH)
    } else {
        APPSHOT_IMAGE_MAX_WIDTH
    };
    let (width, height) = dimensions
        .filter(|(width, height)| *width > 0 && *height > 0)
        .unwrap_or((16, 10));
    let scale = (max_width / width as f32).min(APPSHOT_IMAGE_MAX_HEIGHT / height as f32);
    (width as f32 * scale, height as f32 * scale)
}

pub fn appshot_strip_height(count: usize) -> f32 {
    if count == 0 {
        0.0
    } else {
        STRIP_PAD_TOP + APPSHOT_TILE_HEIGHT
    }
}

pub fn send_button_mode(run_live: bool, has_text: bool) -> SendButtonMode {
    match (run_live, has_text) {
        (false, _) => SendButtonMode::Send,
        (true, true) => SendButtonMode::Queue,
        (true, false) => SendButtonMode::Stop,
    }
}

fn should_publish_optimistic_echo(queue: bool) -> bool {
    !queue
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LinkNotice {
    text: SharedString,
    glyph: NoticeGlyph,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NoticeGlyph {
    Spinner,
    Dot,

    WarningDot,
}

fn link_notice(
    link: crate::state::ChatLink,
    intent: bool,
    loader_shown: bool,
) -> Option<LinkNotice> {
    use crate::state::LinkSync;
    let notice = |text: SharedString, glyph| Some(LinkNotice { text, glyph });
    match link.sync {
        LinkSync::Offline if intent => notice(
            "Offline — messages will send when you're back online.".into(),
            NoticeGlyph::WarningDot,
        ),
        LinkSync::Stalled | LinkSync::Reconnecting if intent => notice(
            "Reconnecting — messages will send once the connection recovers.".into(),
            NoticeGlyph::Spinner,
        ),
        _ if loader_shown => None,
        LinkSync::Offline => notice("Offline".into(), NoticeGlyph::WarningDot),
        LinkSync::Stalled | LinkSync::Reconnecting => {
            notice("Reconnecting…".into(), NoticeGlyph::Spinner)
        }
        LinkSync::Syncing { shown: true } => notice("Syncing…".into(), NoticeGlyph::Spinner),
        LinkSync::Syncing { shown: false } | LinkSync::Live => None,
    }
}

fn begin_interrupt(pending: &mut HashSet<String>, chat_id: &str) -> bool {
    pending.insert(chat_id.to_string())
}

fn retain_live_interrupts(pending: &mut HashSet<String>, mut is_live: impl FnMut(&str) -> bool) {
    pending.retain(|chat_id| is_live(chat_id));
}

fn interrupt_params(chat_id: &str) -> serde_json::Value {
    serde_json::json!({
        "chatId": chat_id,
        "command": { "kind": "interrupt" },
    })
}

fn escape_dismisses_completion(key: &str, completion_open: bool) -> bool {
    key == "escape" && completion_open
}

fn wizard_escape_goes_back(key: &str, input_focused: bool, input_empty: bool) -> bool {
    key == "escape" && (!input_focused || input_empty)
}

fn wizard_escape_dismisses(page: usize, page_has_pick: bool, input_empty: bool) -> bool {
    page == 0 && !page_has_pick && input_empty
}

pub fn pending_input_request(
    transcript: &[SessionMessageEntry],
) -> Option<(String, Vec<UserInputQuestion>)> {
    transcript
        .iter()
        .rev()
        .find(|entry| entry.role == MessageRole::Assistant)
        .and_then(|entry| {
            entry.parts.iter().find_map(|part| match part {
                MessagePart::Input {
                    request_id,
                    questions,
                    resolved: false,
                    ..
                } => Some((request_id.clone(), questions.clone())),
                _ => None,
            })
        })
}

pub fn input_request_resolved(transcript: &[SessionMessageEntry], request_id: &str) -> bool {
    transcript.iter().any(|entry| {
        entry.parts.iter().any(|part| {
            matches!(
                part,
                MessagePart::Input {
                    request_id: rid,
                    resolved: true,
                    ..
                } if rid == request_id
            )
        })
    })
}

#[derive(Debug, Clone, PartialEq)]
pub enum WizardStep {
    Stay,

    AutoAdvance,

    Done(Vec<UserInputAnswer>),
}

#[derive(Debug, Clone)]
pub struct Wizard {
    pub request_id: String,
    pub questions: Vec<UserInputQuestion>,
    pub page: usize,
    picked: Vec<Vec<usize>>,
    typed: Vec<String>,
}

impl Wizard {
    pub fn new(request_id: String, questions: Vec<UserInputQuestion>) -> Self {
        let n = questions.len();
        let typed = questions
            .iter()
            .map(|q| q.prefill.clone().unwrap_or_default())
            .collect();
        Self {
            request_id,
            questions,
            page: 0,
            picked: vec![Vec::new(); n],
            typed,
        }
    }

    pub fn counter(&self) -> String {
        format!("{}/{}", self.page + 1, self.questions.len().max(1))
    }

    pub fn current(&self) -> Option<&UserInputQuestion> {
        self.questions.get(self.page)
    }

    pub fn is_picked(&self, option_ix: usize) -> bool {
        self.picked
            .get(self.page)
            .is_some_and(|p| p.contains(&option_ix))
    }

    pub fn page_has_pick(&self) -> bool {
        self.picked.get(self.page).is_some_and(|p| !p.is_empty())
    }

    pub fn select(&mut self, option_ix: usize) -> WizardStep {
        let Some(question) = self.questions.get(self.page) else {
            return WizardStep::Stay;
        };
        if option_ix >= question.options.len() {
            return WizardStep::Stay;
        }
        let multi = question.multi_select;
        let Some(picked) = self.picked.get_mut(self.page) else {
            return WizardStep::Stay;
        };
        if multi {
            match picked.iter().position(|&p| p == option_ix) {
                Some(at) => {
                    picked.remove(at);
                }
                None => picked.push(option_ix),
            }
            WizardStep::Stay
        } else {
            *picked = vec![option_ix];
            WizardStep::AutoAdvance
        }
    }

    pub fn press_number(&mut self, number: usize) -> WizardStep {
        if number == 0 {
            return WizardStep::Stay;
        }
        self.select(number - 1)
    }

    pub fn set_typed(&mut self, text: String) {
        if let Some(slot) = self.typed.get_mut(self.page) {
            *slot = text;
        }
    }

    pub fn advance(&mut self) -> WizardStep {
        if self.page + 1 < self.questions.len() {
            self.page += 1;
            WizardStep::Stay
        } else {
            WizardStep::Done(self.answers())
        }
    }

    pub fn back(&mut self) -> bool {
        if self.page > 0 {
            self.page -= 1;
            true
        } else {
            false
        }
    }

    pub fn answers(&self) -> Vec<UserInputAnswer> {
        self.questions
            .iter()
            .enumerate()
            .map(|(ix, q)| {
                let typed = self
                    .typed
                    .get(ix)
                    .map(|s| if q.multiline { s.as_str() } else { s.trim() })
                    .unwrap_or("");
                let labels = if !typed.is_empty() || q.multiline {
                    vec![typed.to_string()]
                } else {
                    self.picked
                        .get(ix)
                        .map(|picked| {
                            picked
                                .iter()
                                .filter_map(|&p| q.options.get(p).cloned())
                                .collect()
                        })
                        .unwrap_or_default()
                };
                UserInputAnswer {
                    question_id: q.id.clone(),
                    labels,
                }
            })
            .collect()
    }
}

actions!(
    composer,
    [
        Backspace,
        Delete,
        Left,
        Right,
        Up,
        Down,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        SelectAll,
        Home,
        End,
        SelectHome,
        SelectEnd,
        DocStart,
        DocEnd,
        SelectDocStart,
        SelectDocEnd,
        WordLeft,
        WordRight,
        SelectWordLeft,
        SelectWordRight,
        DeleteWordLeft,
        DeleteWordRight,
        DeleteToLineStart,
        DeleteToLineEnd,
        Copy,
        Cut,
        Paste,
        Newline,
        MessageNewlineOrAccept,
        ModifiedSubmit,
        Submit,
        Undo,
        Redo,
        MentionTab,
        ToggleDictation,
        OutdentList,
    ]
);

const UNDO_COALESCE: Duration = Duration::from_millis(700);

const UNDO_LIMIT: usize = 200;

const MENTION_TOOLTIP_DELAY: Duration = Duration::from_millis(420);
const MENTION_TOOLTIP_HEIGHT: f32 = 24.0;

const MENTION_SIDE_PAD: &str = "\u{00A0}";

const ANNOTATION_SNIPPET_LINES: usize = 4;

const ANNOTATION_TOOLTIP_GAP: f32 = 6.0;

const ANNOTATION_HEADER_HEIGHT: f32 = 28.0;

fn annotation_tooltip_height(annotation: &space_proto::annotation::BrowserAnnotation) -> f32 {
    let lines = annotation.snippet(ANNOTATION_SNIPPET_LINES).lines().count();

    let code = if lines == 0 {
        0.0
    } else {
        1.0 + lines as f32 * 16.0 + 14.0
    };
    2.0 + ANNOTATION_HEADER_HEIGHT + code
}

use space_proto::file_mentions::{FILE_MENTION_SCHEME, local_file_link, local_path_is_safe};

#[derive(Clone)]
struct EditSnapshot {
    content: String,
    selected_range: Range<usize>,
    selection_reversed: bool,
    caret_affinity: CaretAffinity,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileMentionLink {
    range: Range<usize>,
    basename: String,
    path: String,
    kind: ChipKind,

    attachment: Option<u32>,

    annotation: Option<std::sync::Arc<space_proto::annotation::BrowserAnnotation>>,
}

impl FileMentionLink {
    fn prefix(&self) -> char {
        match self.kind {
            ChipKind::Skill => '$',
            ChipKind::Command => '/',
            _ => '@',
        }
    }

    fn is_dir(&self) -> bool {
        self.kind == ChipKind::Directory
    }
}

fn reference_suffix(next: Option<char>) -> (&'static str, usize) {
    match next {
        Some('\n' | '\r') => ("", 0),
        Some(ch) if ch.is_whitespace() => ("", ch.len_utf8()),
        Some(')' | ']' | '}' | '*' | '_' | '~' | ',' | '.' | ';' | ':' | '!' | '?') => ("", 0),
        _ => (" ", 0),
    }
}

fn dropped_reference(content: &str, range: Range<usize>, link: &str) -> Option<(String, usize)> {
    if range.start > range.end || !content.is_char_boundary(range.start) {
        return None;
    }
    let suffix = content.get(range.end..)?;
    let prefix = if range.start > 0
        && content[..range.start]
            .chars()
            .next_back()
            .is_some_and(|ch| {
                !ch.is_whitespace() && !matches!(ch, '(' | '[' | '{' | '*' | '_' | '~')
            }) {
        " "
    } else {
        ""
    };
    let (trailing, advance) = reference_suffix(suffix.chars().next());
    let inserted = format!("{prefix}{link}{trailing}");
    let cursor_advance = inserted.len() + advance;
    Some((inserted, cursor_advance))
}

fn file_mention_links(text: &str) -> Vec<FileMentionLink> {
    space_proto::file_mentions::file_mention_links(text)
        .into_iter()
        .map(|link| FileMentionLink {
            range: link.range,
            basename: link.basename,
            path: link.path,
            kind: if link.is_dir {
                ChipKind::Directory
            } else {
                ChipKind::File
            },
            attachment: None,
            annotation: None,
        })
        .collect()
}

const MASK_GLYPH: char = '•';

#[derive(Debug, Clone, Default)]
struct TextProjection {
    display: String,
    mentions: Vec<(FileMentionLink, Range<usize>)>,
    mappings: Vec<(Range<usize>, Range<usize>)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MentionTooltipTarget {
    range: Range<usize>,
    path: SharedString,

    attachment: Option<u32>,

    annotation: Option<std::sync::Arc<space_proto::annotation::BrowserAnnotation>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum MentionTooltipPhase {
    Hidden,
    Waiting {
        target: MentionTooltipTarget,
        generation: u64,
    },
    Visible {
        target: MentionTooltipTarget,
        generation: u64,
    },
}

impl MentionTooltipPhase {
    fn target(&self) -> Option<&MentionTooltipTarget> {
        match self {
            Self::Hidden => None,
            Self::Waiting { target, .. } | Self::Visible { target, .. } => Some(target),
        }
    }
}

fn mention_tooltip_reduce(
    phase: MentionTooltipPhase,
    pointer_target: Option<MentionTooltipTarget>,
    pointer_in_popup: bool,
    generation: u64,
) -> MentionTooltipPhase {
    match pointer_target {
        Some(target) if phase.target() == Some(&target) => phase,
        Some(target) => MentionTooltipPhase::Waiting { target, generation },
        None if pointer_in_popup && matches!(phase, MentionTooltipPhase::Visible { .. }) => phase,
        None => MentionTooltipPhase::Hidden,
    }
}

fn mention_tooltip_promote(
    phase: MentionTooltipPhase,
    generation: u64,
    target_is_live: bool,
) -> MentionTooltipPhase {
    match phase {
        MentionTooltipPhase::Waiting {
            target,
            generation: current,
        } if current == generation && target_is_live => MentionTooltipPhase::Visible {
            target,
            generation: current,
        },
        MentionTooltipPhase::Waiting {
            generation: current,
            ..
        } if current == generation => MentionTooltipPhase::Hidden,
        phase => phase,
    }
}

fn mention_tooltip_contains(in_chip: bool, in_popup: bool) -> bool {
    in_chip || in_popup
}

fn display_row_segments(
    range: Range<usize>,
    row_ends: impl IntoIterator<Item = usize>,
) -> Vec<(usize, usize, Range<usize>)> {
    let mut segments = Vec::new();
    let mut row_start = 0usize;
    for (row_ix, row_end) in row_ends.into_iter().enumerate() {
        let start = range.start.max(row_start);
        let end = range.end.min(row_end);
        if start < end {
            segments.push((row_ix, row_start, start..end));
        }
        row_start = row_end;
        if row_start >= range.end {
            break;
        }
    }
    segments
}

#[derive(Debug, Clone)]
struct MentionHit {
    target: MentionTooltipTarget,
    bounds: Bounds<Pixels>,
    anchor: Point<Pixels>,
}

fn compact_chip_label(label: &str) -> String {
    compact_chip_label_with_limit(label, 32)
}

fn compact_chip_label_with_limit(label: &str, limit: usize) -> String {
    let graphemes: Vec<_> = label.graphemes(true).collect();
    if graphemes.len() <= limit {
        return label.to_string();
    }
    format!(
        "{}…{}",
        graphemes[..limit - 14].concat(),
        graphemes[graphemes.len() - 12..].concat()
    )
}

fn compact_chip_labels(labels: &[String]) -> Vec<String> {
    let mut shortened: Vec<_> = labels
        .iter()
        .map(|label| compact_chip_label(label))
        .collect();
    let mut limit = 32usize;
    loop {
        let mut distinct: HashMap<&str, std::collections::HashSet<&str>> = HashMap::new();
        for (shown, full) in shortened.iter().zip(labels) {
            distinct.entry(shown).or_default().insert(full);
        }
        let ambiguous: Vec<_> = shortened
            .iter()
            .enumerate()
            .filter_map(|(ix, shown)| (distinct[shown.as_str()].len() > 1).then_some(ix))
            .collect();
        if ambiguous.is_empty() {
            return shortened;
        }
        limit = limit.saturating_mul(2);
        for ix in ambiguous {
            shortened[ix] = compact_chip_label_with_limit(&labels[ix], limit);
        }
    }
}

fn wrap_reference_chips(line: &mut WrappedLine, chips: &[Range<usize>], width: Pixels) {
    if chips.is_empty() {
        return;
    }
    let glyphs: Vec<_> = line
        .runs()
        .iter()
        .enumerate()
        .flat_map(|(run_ix, run)| {
            run.glyphs.iter().enumerate().map(move |(glyph_ix, glyph)| {
                (
                    glyph.index,
                    glyph.position.x,
                    gpui::WrapBoundary { run_ix, glyph_ix },
                )
            })
        })
        .collect();
    let inside = |index| {
        chips
            .iter()
            .any(|range| range.start < index && index < range.end)
    };

    let mut boundaries = line.wrap_boundaries.clone();
    boundaries.clear();
    let mut row = 0;
    while row < glyphs.len() {
        let limit = glyphs[row].1 + width;
        let overflow = (row..glyphs.len()).find(|&i| {
            glyphs
                .get(i + 1)
                .map_or(line.unwrapped_layout.width, |g| g.1)
                > limit
        });
        let Some(overflow) = overflow else {
            break;
        };

        let preferred = (row + 1..=overflow).rev().find(|&i| {
            let index = glyphs[i].0;
            !inside(index)
                && (chips.iter().any(|r| r.start == index || r.end == index)
                    || line.text[..index]
                        .chars()
                        .next_back()
                        .is_some_and(char::is_whitespace))
        });
        let at = preferred
            .or_else(|| (row + 1..=overflow).rev().find(|&i| !inside(glyphs[i].0)))
            .unwrap_or(overflow.max(row + 1));
        if at >= glyphs.len() {
            break;
        }
        boundaries.push(glyphs[at].2);
        row = at;
    }
    let layout = gpui::WrappedLineLayout {
        unwrapped_layout: line.unwrapped_layout.clone(),
        wrap_boundaries: boundaries,
        wrap_width: line.wrap_width,
    };
    *std::ops::DerefMut::deref_mut(line) = std::sync::Arc::new(layout);
}

impl TextProjection {
    fn new(raw: &str) -> Self {
        Self::project(raw, None, false, None)
    }

    fn rich(raw: &str, active: Option<Range<usize>>, live: Option<&HashSet<u32>>) -> Self {
        Self::project(raw, active, true, live)
    }

    fn masked(raw: &str) -> Self {
        let mut projection = Self::default();
        for (start, ch) in raw.char_indices() {
            let display_start = projection.display.len();
            projection.display.push(MASK_GLYPH);
            projection.mappings.push((
                start..start + ch.len_utf8(),
                display_start..projection.display.len(),
            ));
        }
        projection
    }

    fn project(
        raw: &str,
        active: Option<Range<usize>>,
        compact: bool,
        live: Option<&HashSet<u32>>,
    ) -> Self {
        let mut links = file_mention_links(raw);
        links.extend(
            space_proto::invocation::invocation_links(raw)
                .into_iter()
                .map(|(range, invocation)| FileMentionLink {
                    range,
                    basename: if compact && invocation.prefix() == '$' {
                        skill_display_name(invocation.name())
                    } else {
                        invocation.name().to_string()
                    },
                    path: invocation.detail(),
                    kind: if invocation.prefix() == '/' {
                        ChipKind::Command
                    } else {
                        ChipKind::Skill
                    },
                    attachment: None,
                    annotation: None,
                }),
        );
        links.extend(
            space_proto::chat_mentions::chat_mention_links(raw)
                .into_iter()
                .map(|link| FileMentionLink {
                    range: link.range,
                    basename: link.title,
                    path: link.chat_id,
                    kind: ChipKind::Chat,
                    attachment: None,
                    annotation: None,
                }),
        );
        links.extend(
            space_proto::attachment_mentions::attachment_mentions(raw)
                .into_iter()
                .map(|mention| FileMentionLink {
                    range: mention.range,

                    path: if mention.is_image {
                        String::new()
                    } else {
                        mention.label.clone()
                    },
                    basename: mention.label,
                    kind: if mention.is_image {
                        ChipKind::Image
                    } else {
                        ChipKind::File
                    },
                    attachment: Some(mention.index),
                    annotation: None,
                }),
        );
        links.extend(
            space_proto::annotation::annotation_links(raw)
                .into_iter()
                .map(|(range, annotation)| FileMentionLink {
                    range,
                    basename: annotation.label(),
                    path: annotation.element.clone(),
                    kind: ChipKind::Annotation,
                    attachment: None,
                    annotation: Some(std::sync::Arc::new(annotation)),
                }),
        );
        links.sort_by_key(|link| link.range.start);
        let labels = mention_display_labels(&links);
        let labels = if compact {
            compact_chip_labels(&labels)
        } else {
            labels
        };
        let mut projection = Self::default();
        let mut edits: Vec<(Range<usize>, String, Option<FileMentionLink>)> = links
            .into_iter()
            .zip(labels)
            .map(|(link, label)| {
                let label = label.replace(' ', "\u{00A0}");
                if let (Some(index), Some(live)) = (link.attachment, live)
                    && !live.contains(&index)
                {
                    return (link.range.clone(), link.basename.clone(), None);
                }
                let pad = MENTION_SIDE_PAD;
                let display = format!("{pad}{CHIP_ICON_SLOT}{label}{CHIP_TRAILING_PAD}");
                (link.range.clone(), display, Some(link))
            })
            .collect();
        if let Some(active) = active {
            let links: Vec<_> = edits.iter().map(|(range, _, _)| range.clone()).collect();
            for (range, replacement) in composer_markdown::decorations(raw, active) {
                let candidate = links.partition_point(|link| link.end <= range.start);
                if !links
                    .get(candidate)
                    .is_some_and(|link| link.start < range.end)
                {
                    edits.push((range, replacement, None));
                }
            }
        }
        edits.sort_by_key(|(r, _, _)| r.start);
        let mut raw_at = 0;
        for (range, replacement, link) in edits {
            if range.start < raw_at {
                continue;
            }
            projection.display.push_str(&raw[raw_at..range.start]);
            let start = projection.display.len();
            projection.display.push_str(&replacement);
            let display = start..projection.display.len();
            if let Some(link) = link {
                projection.mentions.push((link, display.clone()));
            }
            raw_at = range.end;
            projection.mappings.push((range, display));
        }
        projection.display.push_str(&raw[raw_at..]);
        projection
    }

    fn raw_to_display(&self, raw: usize) -> usize {
        let ix = self.mappings.partition_point(|(range, _)| range.end <= raw);
        if let Some((range, display)) = self.mappings.get(ix) {
            if raw > range.start {
                return display.start;
            }
        }
        let (raw_at, display_at) = ix
            .checked_sub(1)
            .map(|previous| (&self.mappings[previous].0, &self.mappings[previous].1))
            .map_or((0, 0), |(range, display)| (range.end, display.end));
        display_at + raw.saturating_sub(raw_at)
    }

    fn display_to_raw(&self, display_offset: usize) -> usize {
        let ix = self
            .mappings
            .partition_point(|(_, display)| display.end <= display_offset);
        if let Some((range, display)) = self.mappings.get(ix) {
            if display_offset > display.start {
                return if display_offset - display.start < display.len() / 2 {
                    range.start
                } else {
                    range.end
                };
            }
        }
        let (raw_at, display_at) = ix
            .checked_sub(1)
            .map(|previous| (&self.mappings[previous].0, &self.mappings[previous].1))
            .map_or((0, 0), |(range, display)| (range.end, display.end));
        raw_at + display_offset.saturating_sub(display_at)
    }

    fn normalize_range(&self, range: Range<usize>) -> Range<usize> {
        if range.is_empty() {
            for (link, _) in &self.mentions {
                if link.range.start < range.start && range.start < link.range.end {
                    let midpoint = link.range.start + link.range.len() / 2;
                    let at = if range.start < midpoint {
                        link.range.start
                    } else {
                        link.range.end
                    };
                    return at..at;
                }
            }
            return range;
        }
        let mut normalized = range;
        for (link, _) in &self.mentions {
            if normalized.start < link.range.end && normalized.end > link.range.start {
                normalized.start = normalized.start.min(link.range.start);
                normalized.end = normalized.end.max(link.range.end);
            }
        }
        normalized
    }

    fn previous_boundary(&self, raw: usize) -> Option<usize> {
        self.mentions
            .iter()
            .find_map(|(link, _)| (raw == link.range.end).then_some(link.range.start))
    }

    fn next_boundary(&self, raw: usize) -> Option<usize> {
        self.mentions
            .iter()
            .find_map(|(link, _)| (raw == link.range.start).then_some(link.range.end))
    }
}

fn mention_display_labels(links: &[FileMentionLink]) -> Vec<String> {
    let mut groups: HashMap<(char, &str), Vec<&FileMentionLink>> = HashMap::new();
    for link in links {
        groups
            .entry((link.prefix(), &link.basename))
            .or_default()
            .push(link);
    }
    let mut labels: HashMap<(char, &str, &str), String> = HashMap::new();
    links
        .iter()
        .map(|link| {
            labels
                .entry((link.prefix(), &link.basename, &link.path))
                .or_insert_with(|| {
                    let duplicates: Vec<_> = groups[&(link.prefix(), link.basename.as_str())]
                        .iter()
                        .filter(|other| other.path != link.path)
                        .collect();

                    if duplicates.is_empty() || link.kind == ChipKind::Chat {
                        return link.basename.clone();
                    }
                    let parts: Vec<_> = link.path.split('/').collect();
                    let suffix = (1..=parts.len())
                        .map(|count| parts[parts.len() - count..].join("/"))
                        .find(|suffix| {
                            if link.prefix() != '@' {
                                duplicates.iter().all(|other| !other.path.ends_with(suffix))
                            } else {
                                let suffix: Vec<_> = suffix.split('/').collect();
                                duplicates.iter().all(|other| {
                                    !other
                                        .path
                                        .split('/')
                                        .rev()
                                        .take(suffix.len())
                                        .eq(suffix.iter().rev().copied())
                                })
                            }
                        })
                        .unwrap_or_else(|| link.path.clone());
                    if link.prefix() == '@' {
                        suffix
                    } else {
                        format!("{} · {suffix}", link.basename)
                    }
                })
                .clone()
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentMentionSpan {
    pub range: Range<usize>,

    pub path: SharedString,
    pub kind: ChipKind,

    pub attachment: Option<u32>,

    pub upload: Option<SharedString>,
}

fn has_mention_scheme(raw: &str) -> bool {
    raw.contains(FILE_MENTION_SCHEME)
        || raw.contains(space_proto::invocation::INVOCATION_SCHEME)
        || raw.contains(space_proto::attachment_mentions::IMAGE_MENTION_SCHEME)
        || raw.contains(space_proto::attachment_mentions::ATTACHMENT_MENTION_SCHEME)
        || raw.contains(space_proto::chat_mentions::CHAT_MENTION_SCHEME)
        || raw.contains(space_proto::annotation::ANNOTATION_SCHEME)
}

pub fn sent_mention_display(raw: &str) -> Option<(String, Vec<SentMentionSpan>)> {
    if !has_mention_scheme(raw) {
        return None;
    }
    let projection = TextProjection::new(raw);
    if projection.mentions.is_empty() {
        return None;
    }
    let spans = projection
        .mentions
        .iter()
        .map(|(link, display)| SentMentionSpan {
            range: display.clone(),
            path: SharedString::from(format!(
                "{}{}",
                link.path,
                if link.is_dir() { "/" } else { "" }
            )),
            kind: link.kind,
            attachment: link.attachment,
            upload: None,
        })
        .collect();
    Some((projection.display, spans))
}

#[derive(Clone, Copy, PartialEq)]
enum EditKind {
    Insert,
    Delete,
}

const GENERIC_COMPOSER_CONTEXT: &str = "Composer";
pub(crate) const MESSAGE_COMPOSER_CONTEXT: &str = "MessageComposer";
const PALETTE_SEARCH_CONTEXT: &str = "PaletteSearch";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MessageEnterBindingAction {
    Submit,
    ModifiedSubmit,
    NewlineOrAccept,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MessageEnterBinding {
    keystroke: String,
    action: MessageEnterBindingAction,
}

fn message_enter_bindings(
    behavior: ComposerSendBehavior,
    modifier_combo: &str,
) -> Vec<MessageEnterBinding> {
    match behavior {
        ComposerSendBehavior::Enter => vec![
            MessageEnterBinding {
                keystroke: "enter".into(),
                action: MessageEnterBindingAction::Submit,
            },
            MessageEnterBinding {
                keystroke: modifier_combo.into(),
                action: MessageEnterBindingAction::ModifiedSubmit,
            },
        ],
        ComposerSendBehavior::ModEnter => vec![
            MessageEnterBinding {
                keystroke: "enter".into(),
                action: MessageEnterBindingAction::NewlineOrAccept,
            },
            MessageEnterBinding {
                keystroke: modifier_combo.into(),
                action: MessageEnterBindingAction::ModifiedSubmit,
            },
        ],
    }
}

fn message_input_context(wizard_active: bool) -> &'static str {
    if wizard_active {
        GENERIC_COMPOSER_CONTEXT
    } else {
        MESSAGE_COMPOSER_CONTEXT
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EnterOutcome {
    AcceptCompletion,
    Submit,
    Newline,
}

fn enter_outcome(has_completion: bool, fallback: EnterOutcome) -> EnterOutcome {
    if has_completion {
        EnterOutcome::AcceptCompletion
    } else {
        fallback
    }
}

fn input_bindings(context: &'static str) -> Vec<KeyBinding> {
    let ctx = Some(context);
    let mut bindings = vec![
        KeyBinding::new("tab", MentionTab, ctx),
        KeyBinding::new("shift-tab", OutdentList, ctx),
        KeyBinding::new("shift-enter", Newline, ctx),
        KeyBinding::new("backspace", Backspace, ctx),
        KeyBinding::new("shift-backspace", Backspace, ctx),
        KeyBinding::new("delete", Delete, ctx),
        KeyBinding::new("left", Left, ctx),
        KeyBinding::new("right", Right, ctx),
        KeyBinding::new("up", Up, ctx),
        KeyBinding::new("down", Down, ctx),
        KeyBinding::new("shift-left", SelectLeft, ctx),
        KeyBinding::new("shift-right", SelectRight, ctx),
        KeyBinding::new("shift-up", SelectUp, ctx),
        KeyBinding::new("shift-down", SelectDown, ctx),
        KeyBinding::new("home", Home, ctx),
        KeyBinding::new("end", End, ctx),
        KeyBinding::new("shift-home", SelectHome, ctx),
        KeyBinding::new("shift-end", SelectEnd, ctx),
        KeyBinding::new("cmd-left", Home, ctx),
        KeyBinding::new("cmd-right", End, ctx),
        KeyBinding::new("cmd-up", DocStart, ctx),
        KeyBinding::new("cmd-down", DocEnd, ctx),
        KeyBinding::new("shift-cmd-left", SelectHome, ctx),
        KeyBinding::new("shift-cmd-right", SelectEnd, ctx),
        KeyBinding::new("shift-cmd-up", SelectDocStart, ctx),
        KeyBinding::new("shift-cmd-down", SelectDocEnd, ctx),
        KeyBinding::new("cmd-backspace", DeleteToLineStart, ctx),
        KeyBinding::new("cmd-delete", DeleteToLineEnd, ctx),
    ];
    for prefix in ["cmd", "ctrl"] {
        bindings.push(KeyBinding::new(&format!("{prefix}-z"), Undo, ctx));
        bindings.push(KeyBinding::new(&format!("shift-{prefix}-z"), Redo, ctx));
    }

    let word_edit_prefix = if cfg!(target_os = "macos") {
        "alt"
    } else {
        "ctrl"
    };
    bindings.push(KeyBinding::new(
        &format!("{word_edit_prefix}-backspace"),
        DeleteWordLeft,
        ctx,
    ));
    bindings.push(KeyBinding::new(
        &format!("{word_edit_prefix}-delete"),
        DeleteWordRight,
        ctx,
    ));
    bindings.push(KeyBinding::new(
        &format!("{word_edit_prefix}-left"),
        WordLeft,
        ctx,
    ));
    bindings.push(KeyBinding::new(
        &format!("{word_edit_prefix}-right"),
        WordRight,
        ctx,
    ));
    bindings.push(KeyBinding::new(
        &format!("shift-{word_edit_prefix}-left"),
        SelectWordLeft,
        ctx,
    ));
    bindings.push(KeyBinding::new(
        &format!("shift-{word_edit_prefix}-right"),
        SelectWordRight,
        ctx,
    ));
    for prefix in ["cmd", "ctrl"] {
        bindings.push(KeyBinding::new(&format!("{prefix}-a"), SelectAll, ctx));
        bindings.push(KeyBinding::new(&format!("{prefix}-c"), Copy, ctx));
        bindings.push(KeyBinding::new(&format!("{prefix}-x"), Cut, ctx));
        bindings.push(KeyBinding::new(&format!("{prefix}-v"), Paste, ctx));
    }
    bindings
}

pub fn init(cx: &mut App, send_behavior: ComposerSendBehavior) {
    let mut generic_bindings = input_bindings(GENERIC_COMPOSER_CONTEXT);
    generic_bindings.push(KeyBinding::new(
        "enter",
        Submit,
        Some(GENERIC_COMPOSER_CONTEXT),
    ));

    let mut message_bindings = input_bindings(MESSAGE_COMPOSER_CONTEXT);
    for binding in message_enter_bindings(send_behavior, &platform_combo("mod-enter")) {
        match binding.action {
            MessageEnterBindingAction::Submit => message_bindings.push(KeyBinding::new(
                &binding.keystroke,
                Submit,
                Some(MESSAGE_COMPOSER_CONTEXT),
            )),
            MessageEnterBindingAction::ModifiedSubmit => message_bindings.push(KeyBinding::new(
                &binding.keystroke,
                ModifiedSubmit,
                Some(MESSAGE_COMPOSER_CONTEXT),
            )),
            MessageEnterBindingAction::NewlineOrAccept => message_bindings.push(KeyBinding::new(
                &binding.keystroke,
                MessageNewlineOrAccept,
                Some(MESSAGE_COMPOSER_CONTEXT),
            )),
        }
    }

    let word_edit_prefix = if cfg!(target_os = "macos") {
        "alt"
    } else {
        "ctrl"
    };

    let palette = Some(PALETTE_SEARCH_CONTEXT);
    let mut palette_bindings = vec![
        KeyBinding::new("backspace", Backspace, palette),
        KeyBinding::new("shift-backspace", Backspace, palette),
        KeyBinding::new("delete", Delete, palette),
        KeyBinding::new("home", Home, palette),
        KeyBinding::new("end", End, palette),
        KeyBinding::new("shift-left", SelectLeft, palette),
        KeyBinding::new("shift-right", SelectRight, palette),
        KeyBinding::new("cmd-left", Home, palette),
        KeyBinding::new("cmd-right", End, palette),
        KeyBinding::new("shift-cmd-left", SelectHome, palette),
        KeyBinding::new("shift-cmd-right", SelectEnd, palette),
        KeyBinding::new("cmd-backspace", DeleteToLineStart, palette),
    ];
    palette_bindings.push(KeyBinding::new(
        &format!("{word_edit_prefix}-backspace"),
        DeleteWordLeft,
        palette,
    ));
    palette_bindings.push(KeyBinding::new(
        &format!("{word_edit_prefix}-delete"),
        DeleteWordRight,
        palette,
    ));
    palette_bindings.push(KeyBinding::new(
        &format!("{word_edit_prefix}-left"),
        WordLeft,
        palette,
    ));
    palette_bindings.push(KeyBinding::new(
        &format!("{word_edit_prefix}-right"),
        WordRight,
        palette,
    ));
    palette_bindings.push(KeyBinding::new(
        &format!("shift-{word_edit_prefix}-left"),
        SelectWordLeft,
        palette,
    ));
    palette_bindings.push(KeyBinding::new(
        &format!("shift-{word_edit_prefix}-right"),
        SelectWordRight,
        palette,
    ));
    for prefix in ["cmd", "ctrl"] {
        palette_bindings.push(KeyBinding::new(&format!("{prefix}-a"), SelectAll, palette));
        palette_bindings.push(KeyBinding::new(&format!("{prefix}-c"), Copy, palette));
        palette_bindings.push(KeyBinding::new(&format!("{prefix}-x"), Cut, palette));
        palette_bindings.push(KeyBinding::new(&format!("{prefix}-v"), Paste, palette));
        palette_bindings.push(KeyBinding::new(&format!("{prefix}-z"), Undo, palette));
        palette_bindings.push(KeyBinding::new(&format!("shift-{prefix}-z"), Redo, palette));
    }
    cx.bind_keys(palette_bindings);
    cx.bind_keys(generic_bindings);
    cx.bind_keys(message_bindings);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComposerInputEvent {
    Submitted,
    ModifiedSubmitted,
    Edited,
    CursorMoved,
    ViewportChanged,
    MentionNavigate(isize),
    MentionAccept,
    MentionDismiss,

    PastedImages(Vec<gpui::Image>),

    PastedPaths(Vec<PathBuf>),
    PastedText { range: Range<usize>, revision: u64 },

    OpenAttachment(u32),

    AnnotationHovered(Option<u32>),
}

#[derive(Clone)]
enum DictationInputEvent {
    Press,

    Release,
    Changed,
    Submit(u64),
}

struct DictationKey {
    keystroke: Option<Keystroke>,
    _blur: Subscription,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HoldSource {
    Pointer,
    Button,
    Key,
}

struct DictationHold {
    source: HoldSource,

    started: Option<Instant>,
}

const DICTATION_TAP: Duration = Duration::from_millis(300);
impl EventEmitter<DictationInputEvent> for ComposerInput {}

const VOICE_MORPH: Duration = Duration::from_millis(420);
const VOICE_CURVE: motion::CubicBezier = motion::CubicBezier::new(0.2, 0.0, 0.0, 1.0);
const VOICE_LIMIT_WARNING: Duration = Duration::from_secs(10);

const VOICE_TRACK_HEIGHT: f32 = 32.0;
const VOICE_TRACK_GAP: f32 = 8.0;

#[derive(Clone)]
struct VoiceFrame {
    label: String,
    mode: crate::dictation::waveform::Mode,
    bars: Vec<crate::dictation::Bar>,
    level: f32,
    elapsed: Option<Duration>,
}

#[derive(Clone, Copy)]
struct VoiceTween {
    from: f32,
    to: f32,
    start: Instant,
}

impl Default for VoiceTween {
    fn default() -> Self {
        Self {
            from: 0.0,
            to: 0.0,
            start: Instant::now(),
        }
    }
}

impl VoiceTween {
    fn value(&self, now: Instant) -> f32 {
        let raw = now.saturating_duration_since(self.start).as_secs_f32()
            / (VOICE_MORPH.as_secs_f32() * motion::speed_scale());
        motion::lerp(self.from, self.to, VOICE_CURVE.eval(raw))
    }

    fn retarget(&mut self, to: f32, now: Instant, reduced: bool) {
        if self.to == to {
            return;
        }
        self.from = if reduced { to } else { self.value(now) };
        self.to = to;
        self.start = now;
    }

    fn settled(&self, now: Instant) -> bool {
        self.value(now) == self.to
    }
}

#[derive(Clone, PartialEq)]
struct InputLayoutKey {
    width: Pixels,
    font: gpui::Font,
    font_size: Pixels,
    color: gpui::Hsla,
    chip_family: SharedString,
    chip_color: gpui::Hsla,
    syntax: crate::theme::SyntaxPalette,
    marked_range: Option<Range<usize>>,
    placeholder: SharedString,
    mentions_enabled: bool,
    active_line: Option<Range<usize>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum CaretAffinity {
    Upstream,
    #[default]
    Downstream,
}

pub struct ComposerInput {
    key_context: &'static str,

    copies_transcript_selection: bool,
    accessibility_role: Role,
    focus_handle: FocusHandle,
    content: String,
    edit_revision: u64,
    pub(crate) read_only: bool,
    placeholder: SharedString,
    selected_range: Range<usize>,
    selection_reversed: bool,
    caret_affinity: CaretAffinity,
    marked_range: Option<Range<usize>>,

    preferred_column: Option<Pixels>,
    is_selecting: bool,
    drag_position: Option<Point<Pixels>>,
    drag_generation: u64,
    drag_unit: Option<(PressIntent, Range<usize>)>,
    drag_autoscroll_active: bool,

    scroll_top: f32,

    viewport_height: Option<f32>,

    settled_viewport_height: Option<f32>,
    resizing: bool,
    overflow_top_padding: f32,
    needs_measure: bool,
    last_layout_key: Option<InputLayoutKey>,
    last_notified_layout: Option<(Pixels, f32)>,
    max_ascent: f32,
    #[cfg(test)]
    layout_rebuilds: usize,

    #[cfg(test)]
    last_runs: Vec<TextRun>,

    follow_cursor: bool,
    text_size: f32,
    configured_line_height: f32,
    single_line: bool,
    scroll_left: f32,

    last_lines: Vec<WrappedLine>,
    line_starts: Vec<usize>,
    line_indents: Vec<Pixels>,
    last_bounds: Option<Bounds<Pixels>>,
    line_height: Pixels,
    content_height: f32,
    max_line_width: f32,
    last_width: f32,

    projection: TextProjection,
    syntax_source: String,
    syntax_spans: Vec<space_syntax::HighlightSpan>,
    syntax_task: Option<Task<()>>,

    ghost: Option<SharedString>,

    mentions_enabled: bool,

    masked: bool,

    layout_epoch: u64,
    display_is_placeholder: bool,

    blink_anchor: Instant,

    blink_task: Option<Task<()>>,
    dictation: crate::dictation::Dictation,
    transcriber: Option<Box<dyn crate::dictation::Transcriber>>,
    dictation_task: Option<Task<()>>,

    dictation_key: Option<DictationKey>,

    undo_stack: Vec<EditSnapshot>,
    redo_stack: Vec<EditSnapshot>,

    last_edit: Option<(EditKind, usize, Instant)>,

    mention_open: bool,
    mention_has_selection: bool,

    mention_hits: Vec<MentionHit>,

    chip_press: Option<(u32, Point<Pixels>)>,

    attachment_chips: Option<HashMap<u32, ChipAttachment>>,

    attachment_scope: String,
    mention_tooltip: MentionTooltipPhase,

    hovered_annotation: Option<u32>,
    mention_tooltip_generation: u64,
    mention_tooltip_popup: Option<Bounds<Pixels>>,
    mention_tooltip_task: Option<Task<()>>,

    mention_tooltip_view: Option<Entity<MentionPathTooltip>>,
}

impl ComposerInput {
    pub fn new(placeholder: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        Self::with_context(placeholder, GENERIC_COMPOSER_CONTEXT, cx)
    }

    pub fn with_context(
        placeholder: impl Into<SharedString>,
        key_context: &'static str,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            key_context,
            copies_transcript_selection: false,
            accessibility_role: Role::MultilineTextInput,
            focus_handle: cx.focus_handle(),
            content: String::new(),
            edit_revision: 0,
            read_only: false,
            placeholder: placeholder.into(),
            selected_range: 0..0,
            selection_reversed: false,
            caret_affinity: CaretAffinity::Downstream,
            marked_range: None,
            preferred_column: None,
            is_selecting: false,
            drag_position: None,
            drag_generation: 0,
            drag_unit: None,
            drag_autoscroll_active: false,
            scroll_top: 0.0,
            viewport_height: None,
            settled_viewport_height: None,
            resizing: false,
            overflow_top_padding: 0.0,
            needs_measure: true,
            last_layout_key: None,
            last_notified_layout: None,
            max_ascent: INPUT_TEXT_SIZE,
            #[cfg(test)]
            layout_rebuilds: 0,
            #[cfg(test)]
            last_runs: Vec::new(),
            follow_cursor: true,
            text_size: INPUT_TEXT_SIZE,
            configured_line_height: INPUT_LINE_HEIGHT,
            single_line: false,
            scroll_left: 0.0,
            last_lines: Vec::new(),
            line_starts: vec![0],
            line_indents: Vec::new(),
            last_bounds: None,
            line_height: px(INPUT_LINE_HEIGHT),
            content_height: INPUT_LINE_HEIGHT,
            max_line_width: 0.0,
            last_width: 0.0,
            projection: TextProjection::default(),
            syntax_source: String::new(),
            syntax_spans: Vec::new(),
            syntax_task: None,
            ghost: None,
            mentions_enabled: false,
            masked: false,
            layout_epoch: 0,
            display_is_placeholder: true,
            blink_anchor: Instant::now(),
            blink_task: None,
            dictation: Default::default(),
            transcriber: None,
            dictation_task: None,
            dictation_key: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            last_edit: None,
            mention_open: false,
            mention_has_selection: false,
            mention_hits: Vec::new(),
            chip_press: None,
            attachment_chips: None,
            attachment_scope: String::new(),
            mention_tooltip: MentionTooltipPhase::Hidden,
            hovered_annotation: None,
            mention_tooltip_generation: 0,
            mention_tooltip_popup: None,
            mention_tooltip_task: None,
            mention_tooltip_view: None,
        }
    }

    pub fn with_text_metrics(mut self, text_size: f32, line_height: f32) -> Self {
        self.text_size = text_size;
        self.configured_line_height = line_height;
        self.line_height = px(line_height);
        self.content_height = line_height;
        self
    }

    pub(crate) fn with_viewport_height(mut self, height: f32) -> Self {
        let height = height.max(self.configured_line_height);
        self.viewport_height = Some(height);
        self.settled_viewport_height = Some(height);
        self
    }

    pub fn with_single_line(mut self) -> Self {
        self.single_line = true;
        self
    }

    pub(crate) fn with_tab_stop(mut self) -> Self {
        self.focus_handle = self.focus_handle.tab_stop(true);
        self
    }

    pub fn with_masked(mut self) -> Self {
        self.masked = true;
        self.accessibility_role = Role::PasswordInput;
        self.refresh_projection();
        self
    }

    fn set_key_context(&mut self, key_context: &'static str, cx: &mut Context<Self>) {
        if self.key_context != key_context {
            self.key_context = key_context;
            cx.notify();
        }
    }

    pub fn with_accessibility_role(mut self, role: Role) -> Self {
        self.accessibility_role = role;
        self
    }

    fn reset_blink(&mut self) {
        self.blink_anchor = Instant::now();
    }

    pub(crate) fn caret_shown(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        let focused = self.focus_handle.is_focused(window);
        if !focused || !window.is_window_active() {
            self.blink_task = None;
            return false;
        }
        if self.blink_task.is_none() {
            self.blink_task = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(CARET_BLINK_MS))
                        .await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            }));
        }
        caret_visible(self.blink_anchor.elapsed().as_millis() as u64)
    }

    pub fn text(&self) -> &str {
        &self.content
    }

    pub fn set_mention_controls(
        &mut self,
        open: bool,
        has_selection: bool,
        cx: &mut Context<Self>,
    ) {
        if self.mention_open == open && self.mention_has_selection == has_selection {
            return;
        }
        self.mention_open = open;
        self.mention_has_selection = has_selection;
        cx.notify();
    }

    fn enable_mentions(&mut self) {
        self.mentions_enabled = true;
        self.refresh_projection();
    }

    fn editing_source_range(&self) -> Range<usize> {
        let selected = self.selected_range.clone();
        let range = self
            .marked_range
            .as_ref()
            .map_or(selected.clone(), |marked| {
                selected.start.min(marked.start)..selected.end.max(marked.end)
            });
        self.line_range_at(range.start).start..self.line_range_at(range.end).end
    }

    fn refresh_projection(&mut self) {
        self.projection = if self.masked {
            TextProjection::masked(&self.content)
        } else if self.mentions_enabled {
            let live: Option<HashSet<u32>> = self
                .attachment_chips
                .as_ref()
                .map(|images| images.keys().copied().collect());
            TextProjection::rich(
                &self.content,
                Some(self.editing_source_range()),
                live.as_ref(),
            )
        } else {
            TextProjection {
                display: self.content.clone(),
                mentions: Vec::new(),
                mappings: Vec::new(),
            }
        };
    }

    pub fn replace_mention(
        &mut self,
        range: Range<usize>,
        path: &str,
        is_dir: bool,
        cx: &mut Context<Self>,
    ) {
        if !local_path_is_safe(path) {
            return;
        }
        self.replace_mention_link(range, &local_file_link(path, is_dir), cx);
    }

    pub(crate) fn replace_mention_link(
        &mut self,
        range: Range<usize>,
        link: &str,
        cx: &mut Context<Self>,
    ) {
        if self.read_only || self.marked_range.is_some() {
            return;
        }
        self.invalidate_mention_tooltip();
        let (trailing, advance) = reference_suffix(self.content[range.end..].chars().next());
        let inserted = format!("{link}{trailing}");
        self.record_edit(&range, &inserted);
        self.edit_revision = self.edit_revision.wrapping_add(1);
        self.content =
            self.content[..range.start].to_owned() + &inserted + &self.content[range.end..];
        let cursor = range.start + inserted.len() + advance;
        self.selected_range = cursor..cursor;
        self.selection_reversed = false;
        self.caret_affinity = CaretAffinity::Downstream;
        self.preferred_column = None;
        self.refresh_projection();
        self.follow_cursor = true;
        self.reset_blink();
        self.needs_measure = true;
        cx.emit(ComposerInputEvent::Edited);
        cx.notify();
    }

    fn insert_dropped_mention(&mut self, path: &str, is_dir: bool, cx: &mut Context<Self>) -> bool {
        if !local_path_is_safe(path) {
            return false;
        }
        self.insert_reference(&local_file_link(path, is_dir), cx)
    }

    pub(crate) fn remove_attachment_chips(&mut self, index: u32, cx: &mut Context<Self>) -> bool {
        if self.read_only || self.marked_range.is_some() {
            return false;
        }
        let ranges: Vec<Range<usize>> =
            space_proto::attachment_mentions::attachment_mentions(&self.content)
                .into_iter()
                .filter(|mention| mention.index == index)
                .map(|mention| mention.range)
                .collect();
        if ranges.is_empty() {
            return false;
        }
        self.invalidate_mention_tooltip();
        for mut range in ranges.into_iter().rev() {
            let separated =
                range.start == 0 || self.content[..range.start].ends_with(char::is_whitespace);
            if separated && self.content[range.end..].starts_with(' ') {
                range.end += 1;
            }
            self.record_edit(&range, "");
            self.edit_revision = self.edit_revision.wrapping_add(1);
            self.content.replace_range(range.clone(), "");
            let shift = |offset: usize| {
                if offset >= range.end {
                    offset - range.len()
                } else {
                    offset.min(range.start)
                }
            };
            self.selected_range = shift(self.selected_range.start)..shift(self.selected_range.end);
        }
        self.last_edit = None;
        self.selection_reversed = false;
        self.preferred_column = None;
        self.refresh_projection();
        self.reset_blink();
        self.needs_measure = true;
        cx.emit(ComposerInputEvent::Edited);
        cx.notify();
        true
    }

    pub(crate) fn set_attachment_chips(
        &mut self,
        scope: &str,
        attachments: HashMap<u32, Option<std::sync::Arc<gpui::Image>>>,
        cx: &mut Context<Self>,
    ) {
        let unchanged = self.attachment_scope == scope
            && self.attachment_chips.as_ref().is_some_and(|current| {
                current.len() == attachments.len()
                    && attachments.iter().all(|(index, image)| {
                        current.get(index).is_some_and(|known| {
                            known.image.as_ref().map(std::sync::Arc::as_ptr)
                                == image.as_ref().map(std::sync::Arc::as_ptr)
                        })
                    })
            });
        if unchanged {
            return;
        }
        self.attachment_scope = scope.to_string();
        self.attachment_chips = Some(
            attachments
                .into_iter()
                .map(|(index, image)| (index, ChipAttachment { image }))
                .collect(),
        );
        self.invalidate_mention_tooltip();
        self.refresh_projection();
        self.needs_measure = true;
        cx.notify();
    }

    pub(crate) fn insert_reference(&mut self, link: &str, cx: &mut Context<Self>) -> bool {
        if self.read_only || self.marked_range.is_some() {
            return false;
        }
        let range = self.selected_range.clone();
        let Some((inserted, cursor_advance)) =
            dropped_reference(&self.content, range.clone(), link)
        else {
            return false;
        };
        self.invalidate_mention_tooltip();
        self.record_edit(&range, &inserted);
        self.edit_revision = self.edit_revision.wrapping_add(1);
        self.content =
            self.content[..range.start].to_owned() + &inserted + &self.content[range.end..];
        let cursor = range.start + cursor_advance;
        self.selected_range = cursor..cursor;
        self.selection_reversed = false;
        self.caret_affinity = CaretAffinity::Downstream;
        self.preferred_column = None;
        self.refresh_projection();
        self.follow_cursor = true;
        self.reset_blink();
        self.needs_measure = true;
        cx.emit(ComposerInputEvent::Edited);
        cx.notify();
        true
    }

    pub(crate) fn insert_annotation(
        &mut self,
        mut annotation: space_proto::annotation::BrowserAnnotation,
        cx: &mut Context<Self>,
    ) -> Option<u32> {
        if self.read_only || self.marked_range.is_some() {
            return None;
        }
        annotation.index = space_proto::annotation::annotation_links(&self.content)
            .iter()
            .map(|(_, existing)| existing.index)
            .max()
            .unwrap_or(0)
            + 1;
        let index = annotation.index;
        let range = self.selected_range.clone();
        if range.start > range.end || !self.content.is_char_boundary(range.start) {
            return None;
        }
        let lead = if range.start > 0
            && self.content[..range.start]
                .chars()
                .next_back()
                .is_some_and(|ch| !ch.is_whitespace())
        {
            " "
        } else {
            ""
        };
        let (trailing, advance) =
            reference_suffix(self.content.get(range.end..).and_then(|s| s.chars().next()));
        let inserted = format!("{lead}{}{trailing}", annotation.bounded().link());
        self.invalidate_mention_tooltip();
        self.record_edit(&range, &inserted);
        self.edit_revision = self.edit_revision.wrapping_add(1);
        self.content =
            self.content[..range.start].to_owned() + &inserted + &self.content[range.end..];
        let cursor = range.start + inserted.len() + advance;
        self.selected_range = cursor..cursor;
        self.selection_reversed = false;
        self.caret_affinity = CaretAffinity::Downstream;
        self.preferred_column = None;
        self.refresh_projection();
        self.follow_cursor = true;
        self.reset_blink();
        self.needs_measure = true;
        cx.emit(ComposerInputEvent::Edited);
        cx.notify();
        Some(index)
    }

    pub fn replace_plain_token(
        &mut self,
        range: Range<usize>,
        replacement: &str,
        cx: &mut Context<Self>,
    ) {
        if self.read_only {
            return;
        }
        let (trailing, advance) = reference_suffix(self.content[range.end..].chars().next());
        let inserted = format!("{replacement}{trailing}");
        self.record_edit(&range, &inserted);
        self.edit_revision = self.edit_revision.wrapping_add(1);
        self.content =
            self.content[..range.start].to_owned() + &inserted + &self.content[range.end..];
        let cursor = range.start + inserted.len() + advance;
        self.selected_range = cursor..cursor;
        self.selection_reversed = false;
        self.caret_affinity = CaretAffinity::Downstream;
        self.preferred_column = None;
        self.refresh_projection();
        self.follow_cursor = true;
        self.reset_blink();
        self.needs_measure = true;
        cx.emit(ComposerInputEvent::Edited);
        cx.notify();
    }

    fn remove_completion_token(&mut self, mut range: Range<usize>, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        if self.content[..range.start].trim().is_empty()
            && self.content[range.end..].trim().is_empty()
        {
            range = 0..self.content.len();
        } else if (range.start == 0 || self.content[..range.start].ends_with(' '))
            && self.content[range.end..].starts_with(' ')
        {
            range.end += 1;
        }
        self.last_edit = None;
        self.record_edit(&range, "");
        self.last_edit = None;
        self.edit_revision = self.edit_revision.wrapping_add(1);
        self.content.replace_range(range.clone(), "");
        self.selected_range = range.start..range.start;
        self.selection_reversed = false;
        self.caret_affinity = CaretAffinity::Downstream;
        self.preferred_column = None;
        self.refresh_projection();
        self.follow_cursor = true;
        self.needs_measure = true;
        self.reset_blink();
        cx.emit(ComposerInputEvent::Edited);
        cx.notify();
    }

    pub fn is_empty(&self) -> bool {
        self.content.is_empty()
    }

    pub fn set_ghost(&mut self, ghost: Option<SharedString>, cx: &mut Context<Self>) {
        if self.ghost == ghost {
            return;
        }
        self.ghost = ghost;
        cx.notify();
    }

    pub fn has_newline(&self) -> bool {
        self.content.contains('\n')
    }

    pub fn measured_text_width(&self) -> f32 {
        self.max_line_width
    }

    pub fn measured_content_height(&self) -> f32 {
        self.content_height
    }

    pub fn set_placeholder(
        &mut self,
        placeholder: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        self.placeholder = placeholder.into();
        cx.notify();
    }

    pub fn set_text(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.cancel_dictation();
        self.invalidate_mention_tooltip();
        self.edit_revision = self.edit_revision.wrapping_add(1);
        self.content = text.into();
        if self.single_line {
            self.content = self.content.replace(['\r', '\n'], " ");
        }
        let end = self.content.len();
        self.selected_range = end..end;
        self.selection_reversed = false;
        self.caret_affinity = CaretAffinity::Downstream;
        self.preferred_column = None;
        self.marked_range = None;
        self.scroll_top = 0.0;
        self.scroll_left = 0.0;
        self.refresh_projection();
        self.follow_cursor = true;

        self.undo_stack.clear();
        self.redo_stack.clear();
        self.last_edit = None;
        self.reset_blink();
        self.needs_measure = true;
        cx.emit(ComposerInputEvent::Edited);
        cx.notify();
    }

    fn invalidate_mention_tooltip(&mut self) {
        self.mention_tooltip_generation = self.mention_tooltip_generation.wrapping_add(1);
        self.mention_tooltip = MentionTooltipPhase::Hidden;
        self.mention_tooltip_popup = None;
        self.mention_tooltip_task = None;
        self.mention_tooltip_view = None;
    }

    fn set_mention_hits(&mut self, hits: Vec<MentionHit>) {
        self.mention_hits = hits;
        let live = self
            .mention_tooltip
            .target()
            .is_none_or(|target| self.mention_hits.iter().any(|hit| &hit.target == target));
        if !live {
            self.invalidate_mention_tooltip();
        }
    }

    fn start_mention_tooltip_wait(&mut self, target: MentionTooltipTarget, cx: &mut Context<Self>) {
        self.mention_tooltip_generation = self.mention_tooltip_generation.wrapping_add(1);
        let generation = self.mention_tooltip_generation;
        self.mention_tooltip = MentionTooltipPhase::Waiting { target, generation };
        self.mention_tooltip_popup = None;
        self.mention_tooltip_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(MENTION_TOOLTIP_DELAY).await;
            this.update(cx, |input, cx| {
                let live = input.mention_tooltip.target().is_some_and(|target| {
                    input.mention_hits.iter().any(|hit| &hit.target == target)
                });
                let next = mention_tooltip_promote(input.mention_tooltip.clone(), generation, live);
                if next != input.mention_tooltip {
                    input.mention_tooltip = next;
                    input.mention_tooltip_task = None;
                    if let MentionTooltipPhase::Visible { target, generation } =
                        &input.mention_tooltip
                    {
                        input.mention_tooltip_view = Some(cx.new(|_| MentionPathTooltip {
                            path: target.path.clone(),
                            annotation: target.annotation.clone(),
                            activation: *generation,
                        }));
                    }
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    fn is_image_chip(&self, target: &MentionTooltipTarget) -> bool {
        target
            .attachment
            .and_then(|index| self.attachment_chips.as_ref()?.get(&index))
            .is_some_and(|chip| chip.image.is_some())
    }

    fn image_chip_at(&self, position: Point<Pixels>) -> Option<u32> {
        self.mention_hits
            .iter()
            .find(|hit| hit.bounds.contains(&position))
            .filter(|hit| self.is_image_chip(&hit.target))
            .and_then(|hit| hit.target.attachment)
    }

    fn on_mention_pointer_move(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let annotation = (!self.is_selecting)
            .then(|| {
                self.mention_hits
                    .iter()
                    .find(|hit| hit.bounds.contains(&position))
                    .and_then(|hit| hit.target.annotation.as_ref())
                    .map(|annotation| annotation.index)
            })
            .flatten();
        if annotation != self.hovered_annotation {
            self.hovered_annotation = annotation;
            cx.emit(ComposerInputEvent::AnnotationHovered(annotation));
        }
        if self.is_selecting {
            self.invalidate_mention_tooltip();
            return;
        }
        let target = self
            .mention_hits
            .iter()
            .find(|hit| hit.bounds.contains(&position))
            .filter(|hit| !self.is_image_chip(&hit.target))
            .map(|hit| hit.target.clone());
        let in_popup = self
            .mention_tooltip_popup
            .is_some_and(|popup| popup.contains(&position));
        let next_generation = self.mention_tooltip_generation.wrapping_add(1);
        let next = mention_tooltip_reduce(
            self.mention_tooltip.clone(),
            target.clone(),
            in_popup,
            next_generation,
        );
        if next == self.mention_tooltip {
            return;
        }
        match next {
            MentionTooltipPhase::Waiting { target, .. } => {
                self.start_mention_tooltip_wait(target, cx)
            }
            _ => {
                self.invalidate_mention_tooltip();
                self.mention_tooltip = next;
                cx.notify();
            }
        }
    }

    fn visible_mention_tooltip(
        &self,
    ) -> Option<(
        MentionTooltipTarget,
        Point<Pixels>,
        u64,
        Entity<MentionPathTooltip>,
    )> {
        let MentionTooltipPhase::Visible { target, generation } = &self.mention_tooltip else {
            return None;
        };
        self.mention_hits
            .iter()
            .find(|hit| hit.target == *target)
            .and_then(|hit| {
                let view = self.mention_tooltip_view.clone()?;
                Some((target.clone(), hit.anchor, *generation, view))
            })
    }

    fn check_mention_tooltip_visibility(
        &mut self,
        popup: Bounds<Pixels>,
        pointer: Point<Pixels>,
    ) -> bool {
        let Some((target, _, _, _)) = self.visible_mention_tooltip() else {
            return false;
        };
        let in_chip = self
            .mention_hits
            .iter()
            .any(|hit| hit.target == target && hit.bounds.contains(&pointer));
        if mention_tooltip_contains(in_chip, popup.contains(&pointer)) {
            self.mention_tooltip_popup = Some(popup);
            true
        } else {
            self.invalidate_mention_tooltip();
            false
        }
    }

    pub(crate) fn cancel_dictation(&mut self) {
        self.dictation.cancel();
        self.transcriber = None;
        self.dictation_task = None;
    }

    fn begin_dictation(
        &mut self,
        transcriber: Box<dyn crate::dictation::Transcriber>,
        cx: &mut Context<Self>,
    ) {
        self.cancel_dictation();
        self.dictation.begin(
            &self.content,
            self.projection.normalize_range(self.selected_range.clone()),
        );
        self.transcriber = Some(transcriber);
        self.last_edit = None;
        let generation = self.dictation.generation;
        let started = Instant::now();
        self.dictation_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(40))
                    .await;
                if !this
                    .update(cx, |input, cx| {
                        let requesting =
                            input.dictation.phase == crate::dictation::Phase::Requesting;
                        let active = input.poll_dictation(generation, cx);
                        if requesting && input.dictation.phase == crate::dictation::Phase::Listening
                        {
                            tracing::debug!(
                                target: "space_ui::dictation",
                                activation_to_listening_ms = started.elapsed().as_millis(),
                                "Dictation capture ready"
                            );
                        }
                        active
                    })
                    .unwrap_or(false)
                {
                    break;
                }
            }
        }));
        cx.emit(DictationInputEvent::Changed);
        cx.notify();
    }

    pub(crate) fn finish_dictation(&mut self, send: bool, cx: &mut Context<Self>) -> bool {
        if !self.dictation.phase.active() {
            return false;
        }

        if self.dictation.finish(send, Instant::now()) {
            if let Some(transcriber) = &mut self.transcriber {
                transcriber.finish();
            }
        }
        cx.emit(DictationInputEvent::Changed);
        cx.notify();
        true
    }

    fn complete_dictation(&mut self, phase: crate::dictation::Phase, cx: &mut Context<Self>) {
        let send = self.dictation.complete(phase);
        self.transcriber = None;
        self.last_edit = None;
        cx.emit(DictationInputEvent::Changed);
        if send {
            cx.emit(DictationInputEvent::Submit(self.dictation.generation));
        }
        cx.notify();
    }

    fn apply_dictation(&mut self, text: &str, cx: &mut Context<Self>) {
        let before = (!self.dictation.has_partial && !text.is_empty()).then(|| self.snapshot());
        if let Some(cursor) = self.dictation.replace(&mut self.content, text) {
            if let Some(before) = before {
                self.undo_stack.push(before);
                if self.undo_stack.len() > UNDO_LIMIT {
                    self.undo_stack.remove(0);
                }
                self.redo_stack.clear();
            }

            self.selected_range = cursor..cursor;
            self.selection_reversed = false;
            self.caret_affinity = CaretAffinity::Downstream;
            self.preferred_column = None;
            self.edit_revision = self.edit_revision.wrapping_add(1);
            self.refresh_projection();
            self.invalidate_mention_tooltip();
            self.follow_cursor = true;
            self.reset_blink();
            self.needs_measure = true;
            cx.emit(ComposerInputEvent::Edited);
            cx.notify();
        }
    }

    fn poll_dictation(&mut self, generation: u64, cx: &mut Context<Self>) -> bool {
        use crate::dictation::{Event, Phase};
        if generation != self.dictation.generation || !self.dictation.phase.active() {
            return false;
        }
        while let Some(event) = self.transcriber.as_mut().and_then(|service| service.poll()) {
            match event {
                Event::Listening => {
                    if self.dictation.phase == Phase::Requesting {
                        self.dictation.phase = Phase::Listening;
                        self.dictation.meter.start(Instant::now());
                    }
                    cx.emit(DictationInputEvent::Changed);
                    cx.notify();
                }
                Event::Finalizing => {
                    self.finish_dictation(false, cx);
                }
                Event::Partial(text) => self.apply_dictation(&text, cx),
                Event::Final(text) => {
                    if text.trim().is_empty() && !self.dictation.has_partial {
                        self.complete_dictation(Phase::NoSpeech, cx);
                        return false;
                    }
                    self.apply_dictation(&text, cx);
                    self.complete_dictation(Phase::Idle, cx);
                    return false;
                }
                Event::Denied(message) => self.complete_dictation(Phase::Denied(message), cx),
                Event::Unavailable(message) => {
                    self.complete_dictation(Phase::Unavailable(message), cx)
                }
                Event::Failed(message) => self.complete_dictation(Phase::Failed(message), cx),
                Event::Cancelled => {
                    self.cancel_dictation();
                    cx.emit(DictationInputEvent::Changed);
                    cx.notify();
                }
            }
            if !self.dictation.phase.active() {
                self.transcriber = None;
                return false;
            }
        }
        if self.dictation.phase == Phase::Listening
            && let Some(service) = self.transcriber.as_mut()
        {
            let level = service.level();
            if self.dictation.meter.record(Instant::now(), level) {
                cx.emit(DictationInputEvent::Changed);
            }
        }
        if self.dictation.timed_out(Instant::now()) {
            self.complete_dictation(
                Phase::Failed(
                    "Dictation took too long. Your draft is safe. Wait a moment, then try a shorter recording.".into(),
                ),
                cx,
            );
            return false;
        }
        true
    }

    fn toggle_dictation_action(
        &mut self,
        _: &ToggleDictation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dictation_key.is_some() {
            return;
        }
        if !crate::dictation::enabled(cx) && !self.dictation.phase.active() {
            cx.propagate();
            return;
        }

        let equivalents = crate::settings::key_equivalents(cx);
        let parse = |combo: &str| {
            let combo = crate::settings::platform_combo(combo);
            Keystroke::parse(&crate::settings::localize_combo(&combo, &equivalents)).ok()
        };
        let keystroke = parse(&crate::settings::current(cx).keymap.toggle_dictation)
            .or_else(|| parse(crate::settings::ShortcutId::ToggleDictation.default_combo()));
        let blur = cx.on_blur(&self.focus_handle, window, |input, _, cx| {
            input.release_dictation_key(cx);
        });
        self.dictation_key = Some(DictationKey {
            keystroke,
            _blur: blur,
        });
        cx.emit(DictationInputEvent::Press);
    }

    fn release_dictation_key(&mut self, cx: &mut Context<Self>) {
        if self.dictation_key.take().is_some() {
            cx.emit(DictationInputEvent::Release);
        }
    }

    fn on_dictation_key_up(&mut self, event: &KeyUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        let released = self.dictation_key.as_ref().is_some_and(|held| {
            held.keystroke
                .as_ref()
                .is_none_or(|binding| binding.key.eq_ignore_ascii_case(&event.keystroke.key))
        });
        if released {
            self.release_dictation_key(cx);
        }
    }

    fn on_dictation_modifiers(
        &mut self,
        event: &ModifiersChangedEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let released = self
            .dictation_key
            .as_ref()
            .and_then(|held| held.keystroke.as_ref())
            .is_some_and(|binding| {
                let (bound, now) = (&binding.modifiers, &event.modifiers);
                (bound.platform && !now.platform)
                    || (bound.control && !now.control)
                    || (bound.alt && !now.alt)
                    || (bound.shift && !now.shift)
            });
        if released {
            self.release_dictation_key(cx);
        }
    }

    fn snapshot(&self) -> EditSnapshot {
        EditSnapshot {
            content: self.content.clone(),
            selected_range: self.selected_range.clone(),
            selection_reversed: self.selection_reversed,
            caret_affinity: self.caret_affinity,
        }
    }

    fn record_edit(&mut self, range: &Range<usize>, new_text: &str) {
        self.cancel_dictation();
        let kind = if new_text.is_empty() {
            EditKind::Delete
        } else {
            EditKind::Insert
        };

        let coalescible = match kind {
            EditKind::Insert => range.is_empty() && new_text.chars().count() == 1,
            EditKind::Delete => self
                .content
                .get(range.clone())
                .is_some_and(|text| text.graphemes(true).count() == 1),
        };
        let mergeable = coalescible
            && match (kind, &self.last_edit) {
                (EditKind::Insert, Some((EditKind::Insert, at, when))) => {
                    range.is_empty()
                        && range.start == *at
                        && new_text.chars().count() == 1
                        && !new_text.starts_with(['\n', ' ', '\t'])
                        && when.elapsed() < UNDO_COALESCE
                }
                (EditKind::Delete, Some((EditKind::Delete, at, when))) => {
                    range.end == *at && when.elapsed() < UNDO_COALESCE
                }
                _ => false,
            };
        if !mergeable {
            self.undo_stack.push(self.snapshot());
            if self.undo_stack.len() > UNDO_LIMIT {
                self.undo_stack.remove(0);
            }
        }

        self.redo_stack.clear();
        let tail = match kind {
            EditKind::Insert => range.start + new_text.len(),
            EditKind::Delete => range.start,
        };
        self.last_edit = coalescible.then(|| (kind, tail, Instant::now()));
    }

    fn restore(&mut self, snapshot: EditSnapshot, cx: &mut Context<Self>) {
        self.cancel_dictation();
        self.invalidate_mention_tooltip();
        self.edit_revision = self.edit_revision.wrapping_add(1);
        self.content = snapshot.content;
        self.selected_range = snapshot.selected_range;
        self.selection_reversed = snapshot.selection_reversed;
        self.caret_affinity = snapshot.caret_affinity;
        self.preferred_column = None;
        self.marked_range = None;
        self.refresh_projection();
        self.follow_cursor = true;

        self.last_edit = None;
        self.reset_blink();
        self.needs_measure = true;
        cx.emit(ComposerInputEvent::Edited);
        cx.notify();
    }

    fn undo(&mut self, _: &Undo, _: &mut Window, cx: &mut Context<Self>) {
        if self.dictation.phase.active() {
            cx.emit(DictationInputEvent::Changed);
            cx.notify();
        }
        self.cancel_dictation();
        if self.read_only {
            return;
        }
        let Some(previous) = self.undo_stack.pop() else {
            return;
        };
        self.redo_stack.push(self.snapshot());
        self.restore(previous, cx);
    }

    fn redo(&mut self, _: &Redo, _: &mut Window, cx: &mut Context<Self>) {
        if self.dictation.phase.active() {
            cx.emit(DictationInputEvent::Changed);
            cx.notify();
        }
        self.cancel_dictation();
        if self.read_only {
            return;
        }
        let Some(next) = self.redo_stack.pop() else {
            return;
        };
        self.undo_stack.push(self.snapshot());
        self.restore(next, cx);
    }

    pub fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    pub(crate) fn has_selection(&self) -> bool {
        !self.selected_range.is_empty()
    }

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.cancel_dictation();
        self.last_edit = None;
        let offset = self.projection.normalize_range(offset..offset).start;
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        self.caret_affinity = CaretAffinity::Downstream;
        self.preferred_column = None;
        self.follow_cursor = true;
        self.reset_blink();
        cx.emit(ComposerInputEvent::CursorMoved);
        cx.notify();
    }

    fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.cancel_dictation();
        self.last_edit = None;
        self.extend_selection(offset, cx);
    }

    fn extend_selection(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.caret_affinity = CaretAffinity::Downstream;
        self.preferred_column = None;
        let offset = self.projection.normalize_range(offset..offset).start;
        if self.selection_reversed {
            self.selected_range.start = offset;
        } else {
            self.selected_range.end = offset;
        }
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        self.follow_cursor = true;
        self.reset_blink();
        cx.emit(ComposerInputEvent::CursorMoved);
        cx.notify();
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        if let Some(boundary) = self.projection.previous_boundary(offset) {
            return boundary;
        }
        self.content
            .grapheme_indices(true)
            .rev()
            .find_map(|(ix, _)| (ix < offset).then_some(ix))
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        if let Some(boundary) = self.projection.next_boundary(offset) {
            return boundary;
        }
        self.content
            .grapheme_indices(true)
            .find_map(|(ix, _)| (ix > offset).then_some(ix))
            .unwrap_or(self.content.len())
    }

    fn previous_word_boundary(&self, offset: usize) -> usize {
        if self.masked {
            return 0;
        }
        if let Some(boundary) = self.projection.previous_boundary(offset) {
            return boundary;
        }
        self.content
            .split_word_bound_indices()
            .rev()
            .find_map(|(ix, word)| (ix < offset && !word.trim().is_empty()).then_some(ix))
            .unwrap_or(0)
    }

    fn next_word_boundary(&self, offset: usize) -> usize {
        if self.masked {
            return self.content.len();
        }
        if let Some(boundary) = self.projection.next_boundary(offset) {
            return boundary;
        }
        self.content
            .split_word_bound_indices()
            .find_map(|(ix, word)| {
                let end = ix + word.len();
                (end > offset && !word.trim().is_empty()).then_some(end)
            })
            .unwrap_or(self.content.len())
    }

    fn line_range_at(&self, offset: usize) -> Range<usize> {
        let mut offset = offset.min(self.content.len());
        while !self.content.is_char_boundary(offset) {
            offset -= 1;
        }
        let start = self.content[..offset]
            .rfind('\n')
            .map(|i| i + 1)
            .unwrap_or(0);
        let end = self.content[offset..]
            .find('\n')
            .map(|i| offset + i)
            .unwrap_or(self.content.len());
        start..end
    }

    fn line_content_end_at(&self, offset: usize) -> usize {
        let end = self.line_range_at(offset).end;
        if self.content.as_bytes().get(end) == Some(&b'\n')
            && end > 0
            && self.content.as_bytes()[end - 1] == b'\r'
        {
            end - 1
        } else {
            end
        }
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let prev = self.previous_boundary(self.cursor_offset());
            if self.cursor_offset() == prev {
                return;
            }
            self.extend_selection(prev, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let next = self.next_boundary(self.cursor_offset());
            if self.cursor_offset() == next {
                return;
            }
            self.extend_selection(next, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let prev = self.previous_boundary(self.cursor_offset());
            self.move_to(prev, cx);
        } else {
            self.move_to(self.selected_range.start, cx);
        }
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let next = self.next_boundary(self.selected_range.end);
            self.move_to(next, cx);
        } else {
            self.move_to(self.selected_range.end, cx);
        }
    }

    fn up(&mut self, _: &Up, _: &mut Window, cx: &mut Context<Self>) {
        if self.mention_has_selection {
            cx.emit(ComposerInputEvent::MentionNavigate(-1));
            return;
        }
        if let Some((ix, affinity, column)) = self.vertical_target(-1.0) {
            self.move_to(ix, cx);
            self.caret_affinity = affinity;
            self.preferred_column = Some(column);
        }
    }

    fn down(&mut self, _: &Down, _: &mut Window, cx: &mut Context<Self>) {
        if self.mention_has_selection {
            cx.emit(ComposerInputEvent::MentionNavigate(1));
            return;
        }
        if let Some((ix, affinity, column)) = self.vertical_target(1.0) {
            self.move_to(ix, cx);
            self.caret_affinity = affinity;
            self.preferred_column = Some(column);
        }
    }

    fn select_up(&mut self, _: &SelectUp, _: &mut Window, cx: &mut Context<Self>) {
        if let Some((ix, affinity, column)) = self.vertical_target(-1.0) {
            self.select_to(ix, cx);
            self.caret_affinity = affinity;
            self.preferred_column = Some(column);
        }
    }

    fn select_down(&mut self, _: &SelectDown, _: &mut Window, cx: &mut Context<Self>) {
        if let Some((ix, affinity, column)) = self.vertical_target(1.0) {
            self.select_to(ix, cx);
            self.caret_affinity = affinity;
            self.preferred_column = Some(column);
        }
    }

    fn vertical_target(&self, dir: f32) -> Option<(usize, CaretAffinity, Pixels)> {
        let current = self.cursor_point()?;
        let column = self.preferred_column.unwrap_or(current.x);
        let target_y = f32::from(current.y) + dir * f32::from(self.line_height);
        if target_y < 0.0 {
            return Some((0, CaretAffinity::Downstream, column));
        }
        if target_y >= self.content_height {
            return Some((self.content.len(), CaretAffinity::Upstream, column));
        }
        let (index, affinity) = self.caret_for_point(point(column, px(target_y)));
        Some((index, affinity, column))
    }

    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), cx);
    }

    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), cx);
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.select_all_text(cx);
    }

    pub fn select_all_text(&mut self, cx: &mut Context<Self>) {
        self.move_to(0, cx);
        self.select_to(self.content.len(), cx);
    }

    fn home(&mut self, _: &Home, _: &mut Window, cx: &mut Context<Self>) {
        let line = self.line_range_at(self.cursor_offset());
        self.move_to(line.start, cx);
    }

    fn end(&mut self, _: &End, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.line_content_end_at(self.cursor_offset()), cx);
    }

    fn select_home(&mut self, _: &SelectHome, _: &mut Window, cx: &mut Context<Self>) {
        let line = self.line_range_at(self.cursor_offset());
        self.select_to(line.start, cx);
    }

    fn select_end(&mut self, _: &SelectEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.line_content_end_at(self.cursor_offset()), cx);
    }

    fn doc_start(&mut self, _: &DocStart, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
    }

    fn doc_end(&mut self, _: &DocEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.content.len(), cx);
    }

    fn select_doc_start(&mut self, _: &SelectDocStart, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(0, cx);
    }

    fn select_doc_end(&mut self, _: &SelectDocEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.content.len(), cx);
    }

    fn word_left(&mut self, _: &WordLeft, _: &mut Window, cx: &mut Context<Self>) {
        let prev = self.previous_word_boundary(self.cursor_offset());
        self.move_to(prev, cx);
    }

    fn word_right(&mut self, _: &WordRight, _: &mut Window, cx: &mut Context<Self>) {
        let next = self.next_word_boundary(self.cursor_offset());
        self.move_to(next, cx);
    }

    fn select_word_left(&mut self, _: &SelectWordLeft, _: &mut Window, cx: &mut Context<Self>) {
        let prev = self.previous_word_boundary(self.cursor_offset());
        self.select_to(prev, cx);
    }

    fn select_word_right(&mut self, _: &SelectWordRight, _: &mut Window, cx: &mut Context<Self>) {
        let next = self.next_word_boundary(self.cursor_offset());
        self.select_to(next, cx);
    }

    fn delete_to(&mut self, offset: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            if self.cursor_offset() == offset {
                return;
            }
            self.extend_selection(offset, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete_word_left(
        &mut self,
        _: &DeleteWordLeft,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prev = self.previous_word_boundary(self.cursor_offset());
        self.delete_to(prev, window, cx);
    }

    fn delete_word_right(
        &mut self,
        _: &DeleteWordRight,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let next = self.next_word_boundary(self.cursor_offset());
        self.delete_to(next, window, cx);
    }

    fn delete_to_line_start(
        &mut self,
        _: &DeleteToLineStart,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let start = self.line_range_at(self.cursor_offset()).start;
        self.delete_to(start, window, cx);
    }

    fn delete_to_line_end(
        &mut self,
        _: &DeleteToLineEnd,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let end = self.line_content_end_at(self.cursor_offset());
        self.delete_to(end, window, cx);
    }

    fn clipboard_selection(&self) -> Option<(String, String)> {
        if self.selected_range.is_empty() || self.masked {
            return None;
        }
        let selected = self.projection.normalize_range(self.selected_range.clone());
        let raw = self.content[selected.clone()].to_string();
        let mut text = String::new();
        let mut at = selected.start;

        for (link, _) in &self.projection.mentions {
            if link.range.start < selected.start || link.range.end > selected.end {
                continue;
            }
            text.push_str(&self.content[at..link.range.start]);
            text.push_str(&space_proto::invocation::invocation_prompt(
                &space_proto::file_mentions::file_mention_prompt(&self.content[link.range.clone()]),
            ));
            at = link.range.end;
        }
        text.push_str(&self.content[at..selected.end]);
        Some((raw, text))
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if let Some((raw, text)) = self.clipboard_selection() {
            cx.write_to_clipboard(ClipboardItem::new_string_with_json_metadata(
                text.clone(),
                serde_json::json!({
                    "spaceComposerV1": raw,
                    "text": text,
                    "spaceAttachmentScope": self.attachment_scope,
                }),
            ));
        } else if self.copies_transcript_selection
            && let Some(text) = crate::markdown::selection::selected_text()
        {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        if let Some((raw, text)) = self.clipboard_selection() {
            cx.write_to_clipboard(ClipboardItem::new_string_with_json_metadata(
                text.clone(),
                serde_json::json!({
                    "spaceComposerV1": raw,
                    "text": text,
                    "spaceAttachmentScope": self.attachment_scope,
                }),
            ));

            self.last_edit = None;
            self.replace_text_in_range(None, "", window, cx);
            self.last_edit = None;
        }
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        let Some(item) = cx.read_from_clipboard() else {
            return;
        };

        let mut images: Vec<gpui::Image> = Vec::new();
        let mut paths: Vec<PathBuf> = Vec::new();
        for entry in &item.entries {
            match entry {
                ClipboardEntry::Image(image) => images.push(image.clone()),
                ClipboardEntry::ExternalPaths(files) => {
                    paths.extend(files.paths().iter().cloned());
                }
                ClipboardEntry::String(_) => {}
            }
        }
        if !images.is_empty() {
            cx.emit(ComposerInputEvent::PastedImages(images));
            return;
        }
        if !paths.is_empty() {
            cx.emit(ComposerInputEvent::PastedPaths(paths));
            return;
        }
        if let Some(mut text) = item.text() {
            if self.mentions_enabled {
                if let Some(value) = item
                    .metadata()
                    .and_then(|m| serde_json::from_str::<serde_json::Value>(m).ok())
                {
                    if value.get("text").and_then(|v| v.as_str()) == Some(text.as_str()) {
                        if let Some(raw) = value.get("spaceComposerV1").and_then(|v| v.as_str()) {
                            let from_this_draft = value
                                .get("spaceAttachmentScope")
                                .and_then(|v| v.as_str())
                                .is_some_and(|scope| scope == self.attachment_scope);
                            if from_this_draft
                                || space_proto::attachment_mentions::attachment_mentions(raw)
                                    .is_empty()
                            {
                                text = raw.to_owned();
                            }
                        }
                    }
                }
            }

            self.last_edit = None;
            self.replace_text_in_range(None, &text, window, cx);
            self.last_edit = None;
            if self.mentions_enabled && !self.single_line {
                let end = self.cursor_offset();
                cx.emit(ComposerInputEvent::PastedText {
                    range: end.saturating_sub(text.len())..end,
                    revision: self.edit_revision,
                });
            }
        }
    }

    fn apply_pasted_references(
        &mut self,
        original: &str,
        paste_end: usize,
        revision: u64,
        replacements: Vec<(Range<usize>, String)>,
        cx: &mut Context<Self>,
    ) {
        if self.read_only
            || self.dictation.phase.active()
            || self.edit_revision != revision
            || self.text() != original
            || self.marked_range.is_some()
            || self.selected_range != (paste_end..paste_end)
        {
            return;
        }
        self.edit_revision = self.edit_revision.wrapping_add(1);
        let mut cursor = paste_end;
        for (range, link) in replacements.into_iter().rev() {
            cursor = cursor - range.len() + link.len();
            self.content.replace_range(range, &link);
        }

        self.selected_range = cursor..cursor;
        self.refresh_projection();
        self.needs_measure = true;
        self.last_edit = None;
        cx.emit(ComposerInputEvent::Edited);
        cx.notify();
    }

    fn newline(&mut self, _: &Newline, window: &mut Window, cx: &mut Context<Self>) {
        if self.mentions_enabled && self.selected_range.is_empty() && self.marked_range.is_none() {
            if let Some((range, inserted)) =
                composer_markdown::newline_edit(&self.content, self.cursor_offset())
            {
                let range = self.range_to_utf16(&range);
                self.replace_text_in_range(Some(range), &inserted, window, cx);
                return;
            }
        }
        let line_end = self.line_range_at(self.cursor_offset()).end;
        let newline = if self.line_content_end_at(self.cursor_offset()) < line_end {
            "\r\n"
        } else {
            "\n"
        };
        self.replace_text_in_range(None, newline, window, cx);
    }

    fn message_newline_or_accept(
        &mut self,
        _: &MessageNewlineOrAccept,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match enter_outcome(self.mention_has_selection, EnterOutcome::Newline) {
            EnterOutcome::AcceptCompletion => cx.emit(ComposerInputEvent::MentionAccept),
            EnterOutcome::Newline => self.newline(&Newline, window, cx),
            EnterOutcome::Submit => unreachable!("newline action cannot submit"),
        }
    }

    fn submit(&mut self, _: &Submit, _: &mut Window, cx: &mut Context<Self>) {
        match enter_outcome(self.mention_has_selection, EnterOutcome::Submit) {
            EnterOutcome::AcceptCompletion => cx.emit(ComposerInputEvent::MentionAccept),
            EnterOutcome::Submit => cx.emit(ComposerInputEvent::Submitted),
            EnterOutcome::Newline => unreachable!("submit action cannot insert a newline"),
        }
    }

    fn modified_submit(&mut self, _: &ModifiedSubmit, _: &mut Window, cx: &mut Context<Self>) {
        match enter_outcome(self.mention_has_selection, EnterOutcome::Submit) {
            EnterOutcome::AcceptCompletion => cx.emit(ComposerInputEvent::MentionAccept),
            EnterOutcome::Submit => cx.emit(ComposerInputEvent::ModifiedSubmitted),
            EnterOutcome::Newline => unreachable!("submit action cannot insert a newline"),
        }
    }

    fn mention_tab(&mut self, _: &MentionTab, window: &mut Window, cx: &mut Context<Self>) {
        if self.mention_has_selection {
            cx.emit(ComposerInputEvent::MentionAccept);
        } else if !self.indent_list(false, window, cx) {
            cx.propagate();
        }
    }

    fn outdent_list(&mut self, _: &OutdentList, window: &mut Window, cx: &mut Context<Self>) {
        if self.mention_open || !self.indent_list(true, window, cx) {
            cx.propagate();
        }
    }

    fn indent_list(&mut self, outdent: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.mentions_enabled
            || self.read_only
            || self.marked_range.is_some()
            || self.mention_open
        {
            return false;
        }
        let selection = self.selected_range.clone();
        let start = self.line_range_at(selection.start).start;
        let last = if !selection.is_empty() && self.content[..selection.end].ends_with('\n') {
            selection.end - 1
        } else {
            selection.end
        };
        let end = self.line_range_at(last).end;
        let block = &self.content[start..end];
        let mut replacement = String::new();
        let mut changes = Vec::new();
        let mut at = start;
        for (ix, line) in block.split('\n').enumerate() {
            let Some(prefix) = composer_markdown::list_prefix(line) else {
                return false;
            };
            if in_code(&self.content, at + prefix.indent) {
                return false;
            }
            if ix > 0 {
                replacement.push('\n');
            }
            let removed = if outdent {
                line[prefix.indent_start..prefix.indent]
                    .chars()
                    .take(2)
                    .map(char::len_utf8)
                    .sum()
            } else {
                0
            };
            let added = if outdent { 0 } else { 2 };
            replacement.push_str(&line[..prefix.indent_start]);
            if !outdent {
                replacement.push_str("  ");
            }
            replacement.push_str(&line[prefix.indent_start + removed..]);
            changes.push((at + prefix.indent_start, removed, added));
            at += line.len() + 1;
        }
        let remap = |offset: usize| -> usize {
            let mut result = offset as isize;
            for &(at, removed, added) in &changes {
                if offset >= at {
                    result += added as isize - removed.min(offset - at) as isize;
                }
            }
            result.max(0) as usize
        };
        let next = remap(selection.start)..remap(selection.end);
        let reversed = self.selection_reversed;
        let edit = self.range_to_utf16(&(start..end));
        self.last_edit = None;
        self.replace_text_in_range(Some(edit), &replacement, window, cx);
        self.selected_range = next;
        self.selection_reversed = reversed;
        self.refresh_projection();
        self.last_edit = None;
        cx.notify();
        true
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key == "escape" && self.dictation.phase.active() {
            self.cancel_dictation();
            cx.emit(DictationInputEvent::Changed);
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if escape_dismisses_completion(&event.keystroke.key, self.mention_open) {
            cx.emit(ComposerInputEvent::MentionDismiss);
            cx.stop_propagation();
        }
    }

    fn point_for_index(&self, index: usize) -> Option<Point<Pixels>> {
        self.point_for_display_index(self.projection.raw_to_display(index))
    }

    fn cursor_point(&self) -> Option<Point<Pixels>> {
        self.point_for_display_index_with_affinity(
            self.projection.raw_to_display(self.cursor_offset()),
            self.caret_affinity,
        )
    }

    fn point_for_display_index(&self, index: usize) -> Option<Point<Pixels>> {
        self.point_for_display_index_with_affinity(index, CaretAffinity::Downstream)
    }

    fn point_for_display_index_with_affinity(
        &self,
        index: usize,
        affinity: CaretAffinity,
    ) -> Option<Point<Pixels>> {
        for (line_ix, line) in self.last_lines.iter().enumerate() {
            let line_start = *self.line_starts.get(line_ix)?;
            let line_len = line.len();
            if index < line_start {
                continue;
            }
            if index <= line_start + line_len {
                let relative_index = index - line_start;
                let local = if affinity == CaretAffinity::Downstream {
                    line.wrap_boundaries()
                        .iter()
                        .position(|boundary| {
                            line.runs()[boundary.run_ix].glyphs[boundary.glyph_ix].index
                                == relative_index
                        })
                        .map(|row| point(px(0.0), self.line_height * (row + 1)))
                        .or_else(|| line.position_for_index(relative_index, self.line_height))?
                } else {
                    line.position_for_index(relative_index, self.line_height)?
                };
                let y_offset: f32 = self
                    .last_lines
                    .iter()
                    .take(line_ix)
                    .map(|l| f32::from(l.size(self.line_height).height))
                    .sum();
                let indent = if local.y > px(0.0) {
                    self.line_indents.get(line_ix).copied().unwrap_or_default()
                } else {
                    px(0.0)
                };
                return Some(point(local.x + indent, local.y + px(y_offset)));
            }
        }
        None
    }

    fn chip_label_offset(
        &self,
        label: usize,
        row_top: Pixels,
        room: Pixels,
        window: &Window,
    ) -> Pixels {
        let line_ix = self
            .line_starts
            .partition_point(|start| *start <= label)
            .saturating_sub(1);
        match (self.last_lines.get(line_ix), self.line_starts.get(line_ix)) {
            (Some(line), Some(start)) => chip_label_offset(
                &line.unwrapped_layout,
                label - start,
                row_top,
                self.line_height,
                room,
                window,
            ),
            _ => px(0.0),
        }
    }

    fn bounds_for_display_range(&self, range: Range<usize>) -> Vec<Bounds<Pixels>> {
        let mut bounds = Vec::new();
        let mut y_offset = px(0.0);
        for (line_ix, line) in self.last_lines.iter().enumerate() {
            let line_start = self.line_starts.get(line_ix).copied().unwrap_or(0);
            let local_start = range.start.saturating_sub(line_start).min(line.len());
            let local_end = range.end.saturating_sub(line_start).min(line.len());
            if local_start >= local_end
                || range.end <= line_start
                || range.start >= line_start + line.len()
            {
                y_offset += line.size(self.line_height).height;
                continue;
            }

            let row_ends = line
                .wrap_boundaries()
                .iter()
                .map(|boundary| line.runs()[boundary.run_ix].glyphs[boundary.glyph_ix].index)
                .chain(std::iter::once(line.len()));
            for (row_ix, row_start, segment) in
                display_row_segments(local_start..local_end, row_ends)
            {
                let row_y = y_offset + self.line_height * row_ix;
                let start_x = if segment.start == row_start {
                    px(0.0)
                } else {
                    line.position_for_index(segment.start, self.line_height)
                        .map(|point| point.x)
                        .unwrap_or(px(0.0))
                };
                if let Some(end_point) = line.position_for_index(segment.end, self.line_height)
                    && end_point.x > start_x
                {
                    bounds.push(Bounds::new(
                        point(
                            start_x
                                + if row_ix > 0 {
                                    self.line_indents.get(line_ix).copied().unwrap_or_default()
                                } else {
                                    px(0.0)
                                },
                            row_y,
                        ),
                        size(end_point.x - start_x, self.line_height),
                    ));
                }
            }
            y_offset += line.size(self.line_height).height;
        }
        bounds
    }

    fn caret_for_point(&self, position: Point<Pixels>) -> (usize, CaretAffinity) {
        if self.display_is_placeholder {
            return (0, CaretAffinity::Downstream);
        }
        let mut y = f32::from(position.y);
        if y < 0.0 {
            return (0, CaretAffinity::Downstream);
        }
        for (line_ix, line) in self.last_lines.iter().enumerate() {
            let height = f32::from(line.size(self.line_height).height);
            let line_start = self.line_starts.get(line_ix).copied().unwrap_or(0);
            if y < height || line_ix + 1 == self.last_lines.len() {
                let indent = if y >= f32::from(self.line_height) {
                    self.line_indents.get(line_ix).copied().unwrap_or_default()
                } else {
                    px(0.0)
                };
                let local = point(position.x - indent, px(y.min(height - 1.0).max(0.0)));
                let ix = line
                    .closest_index_for_position(local, self.line_height)
                    .unwrap_or_else(|ix| ix);
                let affinity = line
                    .wrap_boundaries()
                    .iter()
                    .position(|boundary| {
                        line.runs()[boundary.run_ix].glyphs[boundary.glyph_ix].index == ix
                    })
                    .filter(|row| local.y < self.line_height * (row + 1))
                    .map_or(CaretAffinity::Downstream, |_| CaretAffinity::Upstream);
                let mut raw = self
                    .projection
                    .display_to_raw((line_start + ix).min(self.projection.display.len()));

                if raw > 0
                    && self.content.as_bytes().get(raw) == Some(&b'\n')
                    && self.content.as_bytes()[raw - 1] == b'\r'
                {
                    raw -= 1;
                }
                return (raw, affinity);
            }
            y -= height;
        }
        (self.content.len(), CaretAffinity::Upstream)
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        self.caret_for_mouse_position(position).0
    }

    fn caret_for_mouse_position(&self, position: Point<Pixels>) -> (usize, CaretAffinity) {
        let Some(bounds) = self.last_bounds else {
            return (0, CaretAffinity::Downstream);
        };
        let local = point(
            position.x - bounds.left() + px(self.scroll_left),
            position.y - bounds.top() + px(self.scroll_top),
        );
        self.caret_for_point(local)
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.invalidate_mention_tooltip();
        window.focus(&self.focus_handle, cx);
        let intent = press_intent(event.click_count, event.modifiers.shift);
        self.chip_press = (intent == PressIntent::PlaceCaret)
            .then(|| self.image_chip_at(event.position))
            .flatten()
            .map(|index| (index, event.position));
        self.is_selecting = true;
        self.drag_position = Some(event.position);
        self.drag_unit = None;
        self.drag_generation = self.drag_generation.wrapping_add(1);
        self.drag_autoscroll_active = false;
        match intent {
            PressIntent::Word | PressIntent::Line => {
                let index = self.index_for_mouse_position(event.position);
                let range = if intent == PressIntent::Word {
                    self.mention_hits
                        .iter()
                        .find(|hit| hit.bounds.contains(&event.position))
                        .map(|hit| hit.target.range.clone())
                        .unwrap_or_else(|| self.selection_unit(intent, index))
                } else {
                    self.selection_unit(intent, index)
                };
                self.move_to(range.start, cx);
                self.select_to(range.end, cx);
                self.drag_unit = Some((intent, range));
            }
            PressIntent::ExtendSelection => {
                let (index, affinity) = self.caret_for_mouse_position(event.position);
                self.select_to(index, cx);
                self.caret_affinity = affinity;
            }
            PressIntent::PlaceCaret => {
                let (index, affinity) = self.caret_for_mouse_position(event.position);
                self.move_to(index, cx);
                self.caret_affinity = affinity;
            }
        }
    }

    fn selection_unit(&self, intent: PressIntent, index: usize) -> Range<usize> {
        let range = if intent == PressIntent::Line {
            let mut range = self.line_range_at(index);
            if range.end < self.content.len() {
                range.end += 1;
            }
            range
        } else {
            if let Some((link, _)) = self
                .projection
                .mentions
                .iter()
                .find(|(link, _)| link.range.start <= index && index < link.range.end)
            {
                return link.range.clone();
            }
            word_range(&self.content, index)
        };
        self.projection.normalize_range(range)
    }

    fn drag_select_to(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some((intent, anchor)) = self.drag_unit.clone() {
            let range = self.selection_unit(intent, index);
            if range.start < anchor.start {
                self.move_to(anchor.end, cx);
                self.select_to(range.start, cx);
            } else {
                self.move_to(anchor.start, cx);
                self.select_to(range.end.max(anchor.end), cx);
            }
        } else {
            self.select_to(index, cx);
        }
    }

    fn drag_select_at(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let (index, affinity) = self.caret_for_mouse_position(position);
        self.drag_select_to(index, cx);
        if self.drag_unit.is_none() {
            self.caret_affinity = affinity;
        }
    }

    fn on_mouse_up(&mut self, event: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some((index, down)) = self.chip_press.take()
            && self.image_chip_at(event.position) == Some(index)
            && (event.position - down).magnitude() <= 4.0
        {
            cx.emit(ComposerInputEvent::OpenAttachment(index));
        }
        self.is_selecting = false;
        self.drag_position = None;
        self.drag_generation = self.drag_generation.wrapping_add(1);
        self.drag_autoscroll_active = false;
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        self.on_mention_pointer_move(event.position, cx);
        if self.is_selecting {
            self.drag_position = Some(event.position);
            let position = self.drag_selection_position(event.position);
            self.drag_select_at(position, cx);
            if self.drag_scroll_delta(event.position) != 0.0 && !self.drag_autoscroll_active {
                self.start_drag_autoscroll(cx);
            }
        }
    }

    fn start_drag_autoscroll(&mut self, cx: &mut Context<Self>) {
        self.drag_autoscroll_active = true;
        let generation = self.drag_generation;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(DRAG_SCROLL_FRAME_MS))
                    .await;
                let keep_running = this
                    .update(cx, |input, cx| input.drag_autoscroll_tick(generation, cx))
                    .unwrap_or(false);
                if !keep_running {
                    break;
                }
            }
        })
        .detach();
    }

    fn drag_selection_position(&self, position: Point<Pixels>) -> Point<Pixels> {
        let Some(bounds) = self.last_bounds else {
            return position;
        };
        point(
            position.x.clamp(bounds.left(), bounds.right() - px(0.5)),
            position.y.clamp(bounds.top(), bounds.bottom() - px(0.5)),
        )
    }

    fn drag_scroll_delta(&self, position: Point<Pixels>) -> f32 {
        let Some(bounds) = self.last_bounds else {
            return 0.0;
        };
        input_drag_scroll_delta(
            f32::from(position.y),
            f32::from(bounds.top()),
            f32::from(bounds.bottom()),
            f32::from(self.line_height),
        )
    }

    fn drag_autoscroll_tick(&mut self, generation: u64, cx: &mut Context<Self>) -> bool {
        if !self.is_selecting || self.drag_generation != generation {
            return false;
        }
        let (Some(position), Some(bounds)) = (self.drag_position, self.last_bounds) else {
            self.drag_autoscroll_active = false;
            return false;
        };
        let delta = self.drag_scroll_delta(position);
        if delta == 0.0 {
            self.drag_autoscroll_active = false;
            return false;
        }
        let next = (self.scroll_top + delta).clamp(
            0.0,
            input_max_scroll(
                self.content_height,
                self.settled_viewport_height
                    .unwrap_or(f32::from(bounds.size.height)),
            ),
        );
        if next == self.scroll_top {
            self.drag_autoscroll_active = false;
            return false;
        }
        self.scroll_top = next;
        let edge_position = self.drag_selection_position(position);
        self.drag_select_at(edge_position, cx);

        self.follow_cursor = false;
        true
    }

    fn on_scroll_wheel(
        &mut self,
        event: &ScrollWheelEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(bounds) = self.last_bounds else {
            return;
        };
        let viewport_height = self
            .settled_viewport_height
            .unwrap_or(f32::from(bounds.size.height));
        let delta_y = f32::from(event.delta.pixel_delta(self.line_height).y);
        let next = input_scroll_offset(
            self.scroll_top,
            delta_y,
            self.content_height,
            viewport_height,
        );
        if next == self.scroll_top {
            if delta_y != 0.0 && input_max_scroll(self.content_height, viewport_height) > 0.0 {
                cx.stop_propagation();
            }
            return;
        }
        self.invalidate_mention_tooltip();
        self.scroll_top = next;
        self.follow_cursor = false;
        cx.stop_propagation();
        cx.emit(ComposerInputEvent::ViewportChanged);
        cx.notify();
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        Self::utf8_offset(&self.content, offset)
    }

    fn utf8_offset(text: &str, offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;
        for ch in text.chars() {
            if utf16_count >= offset {
                break;
            }
            utf16_count += ch.len_utf16();
            utf8_offset += ch.len_utf8();
        }
        utf8_offset
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16_offset = 0;
        let mut utf8_count = 0;
        for ch in self.content.chars() {
            if utf8_count >= offset {
                break;
            }
            utf8_count += ch.len_utf8();
            utf16_offset += ch.len_utf16();
        }
        utf16_offset
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range.start)..self.offset_from_utf16(range.end)
    }

    fn layout_text(
        &mut self,
        width: Pixels,
        style: &TextStyle,
        window: &mut Window,
        cx: &App,
    ) -> f32 {
        let theme = Theme::of(cx);
        let key = InputLayoutKey {
            width,
            font: style.font(),
            font_size: style.font_size.to_pixels(window.rem_size()),
            color: style.color,
            chip_family: theme.font_mono.clone(),
            chip_color: theme.code_text,
            syntax: theme.syntax.clone(),
            marked_range: self.marked_range.clone(),
            placeholder: self.placeholder.clone(),
            mentions_enabled: self.mentions_enabled,
            active_line: self.mentions_enabled.then(|| self.editing_source_range()),
        };

        if !self.needs_measure && self.last_layout_key.as_ref() == Some(&key) {
            self.layout_epoch += 1;
            return self.content_height;
        }
        #[cfg(test)]
        {
            self.layout_rebuilds += 1;
        }

        self.refresh_projection();
        let (display, is_placeholder) = if self.content.is_empty() {
            (self.placeholder.clone(), true)
        } else {
            (SharedString::from(self.projection.display.clone()), false)
        };
        let font_size = style.font_size.to_pixels(window.rem_size());
        self.line_height = px(self.configured_line_height);

        let (chip_font, chip_color) = {
            let theme = Theme::of(cx);
            (gpui::font(theme.font_mono.clone()), theme.code_text)
        };
        let run_for = |len: usize, underline: bool, code: bool| TextRun {
            len,
            font: if code {
                chip_font.clone()
            } else {
                style.font()
            },
            color: if code { chip_color } else { style.color },

            background_color: None,
            underline: underline.then_some(UnderlineStyle {
                color: Some(style.color),
                thickness: px(1.0),
                wavy: false,
            }),
            strikethrough: None,
        };
        let raw_faces = if self.mentions_enabled && !is_placeholder {
            composer_markdown::faces(&self.content)
        } else {
            Vec::new()
        };
        let faces = if self.mentions_enabled && !is_placeholder {
            raw_faces
                .iter()
                .cloned()
                .map(|(range, face)| {
                    (
                        self.projection.raw_to_display(range.start)
                            ..self.projection.raw_to_display(range.end),
                        face,
                    )
                })
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let syntax: Vec<_> = if self.mentions_enabled && self.syntax_source == self.content {
            self.syntax_spans
                .iter()
                .map(|span| {
                    (
                        self.projection.raw_to_display(span.range.start)
                            ..self.projection.raw_to_display(span.range.end),
                        span.kind,
                    )
                })
                .collect()
        } else {
            Vec::new()
        };
        let marked = self.marked_range.as_ref().map(|r| {
            self.projection.raw_to_display(r.start)..self.projection.raw_to_display(r.end)
        });
        let mut boundaries = vec![0, display.len()];
        for (range, _) in &syntax {
            boundaries.extend([range.start, range.end]);
        }
        for (range, _) in &faces {
            boundaries.extend([range.start, range.end]);
        }
        for (_, range) in &self.projection.mentions {
            boundaries.extend([range.start, range.end]);
            for pad in chip_pad_ranges(range) {
                boundaries.extend([pad.start, pad.end]);
            }
        }
        if let Some(range) = &marked {
            boundaries.extend([range.start, range.end]);
        }
        boundaries.sort_unstable();
        boundaries.dedup();
        let mut face_events: Vec<_> = faces
            .iter()
            .flat_map(|(range, face)| {
                [
                    (range.start, *face as usize, 1isize),
                    (range.end, *face as usize, -1isize),
                ]
            })
            .collect();
        face_events.sort_by_key(|event| event.0);
        let mut face_event = 0;
        let mut face_depth = [0isize; 4];
        let runs: Vec<TextRun> = boundaries
            .windows(2)
            .filter(|r| r[1] > r[0])
            .map(|r| {
                while face_event < face_events.len() && face_events[face_event].0 <= r[0] {
                    let (_, face, delta) = face_events[face_event];
                    face_depth[face] += delta;
                    face_event += 1;
                }
                let mention_ix = self
                    .projection
                    .mentions
                    .partition_point(|(_, range)| range.end <= r[0]);
                let chip_range = self
                    .projection
                    .mentions
                    .get(mention_ix)
                    .map(|(_, range)| range)
                    .filter(|range| range.contains(&r[0]));
                let chip = chip_range.is_some();
                let code = face_depth[composer_markdown::Face::Code as usize] > 0;
                let mut run = run_for(
                    r[1] - r[0],
                    marked.as_ref().is_some_and(|range| range.contains(&r[0])),
                    code,
                );
                if chip_range.is_some_and(|range| {
                    chip_pad_ranges(range).iter().any(|pad| pad.contains(&r[0]))
                }) {
                    run.font.family = CHIP_PAD_FAMILY.into();
                }
                if !chip {
                    if face_depth[composer_markdown::Face::Bold as usize] > 0 {
                        run.font.weight = gpui::FontWeight::BOLD;
                    }
                    if face_depth[composer_markdown::Face::Italic as usize] > 0 {
                        run.font.style = gpui::FontStyle::Italic;
                    }
                    if code {
                        run.background_color = Some(theme.code_wash);
                    }
                    if face_depth[composer_markdown::Face::Strikethrough as usize] > 0 {
                        run.strikethrough = Some(gpui::StrikethroughStyle {
                            thickness: px(1.0),
                            color: Some(style.color),
                        });
                    }
                }
                if code && !chip {
                    run.color = style.color;
                    if let Some((_, kind)) = syntax
                        .get(syntax.partition_point(|(range, _)| range.end <= r[0]))
                        .filter(|(range, _)| range.contains(&r[0]))
                    {
                        run.color = Theme::of(cx).syntax.color(*kind);
                    }
                }
                run
            })
            .collect();
        #[cfg(test)]
        {
            self.last_runs = runs.clone();
        }

        let mut lines = Vec::new();
        let mut indents = Vec::new();
        let mut display_at = 0;
        let mut raw_at = 0;
        let mut run_at = 0;
        let run_ranges: Vec<_> = runs
            .iter()
            .map(|run| {
                let range = run_at..run_at + run.len;
                run_at = range.end;
                (range, run)
            })
            .collect();
        let code_ranges: Vec<_> = raw_faces
            .iter()
            .filter(|(_, face)| *face == composer_markdown::Face::Code)
            .map(|(range, _)| range)
            .collect();
        for text in display.split('\n') {
            let raw_line = self
                .content
                .get(raw_at..)
                .unwrap_or_default()
                .split('\n')
                .next()
                .unwrap_or_default();
            let mut indent = px(0.0);
            if self.mentions_enabled && !is_placeholder {
                if let Some(prefix) = composer_markdown::list_prefix(raw_line).filter(|prefix| {
                    let marker_at = raw_at + prefix.indent;
                    let code_ix = code_ranges.partition_point(|range| range.end <= marker_at);
                    !code_ranges
                        .get(code_ix)
                        .is_some_and(|range| range.contains(&marker_at))
                }) {
                    let end = self
                        .projection
                        .raw_to_display(raw_at + prefix.end)
                        .saturating_sub(display_at)
                        .min(text.len());
                    let marker: SharedString = text[..end].to_string().into();
                    let marker_run = run_for(marker.len(), false, false);
                    indent = window
                        .text_system()
                        .shape_line(marker, font_size, &[marker_run], None)
                        .width
                        .min(width * 0.4);
                }
            }
            let end = display_at + text.len();
            let first_run = run_ranges.partition_point(|(r, _)| r.end <= display_at);
            let line_runs: Vec<TextRun> = run_ranges[first_run..]
                .iter()
                .take_while(|(r, _)| r.start < end)
                .filter_map(|(range, run)| {
                    let len = range
                        .end
                        .min(end)
                        .saturating_sub(range.start.max(display_at));
                    (len > 0).then(|| TextRun {
                        len,
                        ..(*run).clone()
                    })
                })
                .collect();
            if let Ok(shaped) = window.text_system().shape_text(
                text.to_string().into(),
                font_size,
                &line_runs,
                (!self.single_line).then_some((width - indent).max(px(20.0))),
                None,
            ) {
                let chips: Vec<_> = self.projection.mentions[self
                    .projection
                    .mentions
                    .partition_point(|(_, r)| r.end <= display_at)..]
                    .iter()
                    .take_while(|(_, r)| r.start < end)
                    .filter(|(_, r)| r.start >= display_at && r.end <= end)
                    .map(|(_, r)| r.start - display_at..r.end - display_at)
                    .collect();
                for mut line in shaped {
                    if !self.single_line {
                        wrap_reference_chips(&mut line, &chips, (width - indent).max(px(20.0)));
                    }
                    lines.push(line);
                    indents.push(indent);
                }
            }
            display_at = end + 1;
            raw_at += raw_line.len() + 1;
        }
        self.line_indents = indents;

        let mut line_starts = Vec::with_capacity(lines.len());
        let mut at = 0usize;
        for line in &lines {
            line_starts.push(at);
            at += line.len() + 1;
        }
        if line_starts.is_empty() {
            line_starts.push(0);
        }

        let content_height: f32 = lines
            .iter()
            .map(|l| f32::from(l.size(self.line_height).height))
            .sum();
        let max_line_width: f32 = lines
            .iter()
            .map(|l| f32::from(l.unwrapped_layout.width))
            .fold(0.0, f32::max);

        self.display_is_placeholder = is_placeholder;
        self.max_ascent = lines
            .iter()
            .map(|line| f32::from(line.unwrapped_layout.ascent))
            .fold(INPUT_TEXT_SIZE, f32::max);
        self.last_layout_key = Some(key);
        self.last_lines = lines;
        self.line_starts = line_starts;
        self.content_height = content_height.max(self.configured_line_height);
        self.max_line_width = if is_placeholder { 0.0 } else { max_line_width };
        self.last_width = f32::from(width);
        self.needs_measure = false;
        self.layout_epoch += 1;
        self.content_height
    }

    fn paint_bounds(&self, bounds: Bounds<Pixels>) -> Bounds<Pixels> {
        let visible = f32::from(bounds.size.height);
        let top_overflow = input_overflow_edges(
            self.content_height,
            self.settled_viewport_height.unwrap_or(visible),
            visible,
            self.scroll_top,
        )
        .0;
        let top_padding = if top_overflow {
            self.overflow_top_padding
        } else {
            0.0
        };
        let height = input_reveal_height(
            visible,
            self.scroll_top,
            f32::from(self.line_height),
            self.resizing,
        );
        Bounds::new(
            point(bounds.left(), bounds.top() - px(top_padding)),
            size(bounds.size.width, px(height + top_padding)),
        )
    }

    fn clamp_scroll(&mut self, element_height: f32) -> bool {
        if self.single_line {
            let previous = self.scroll_left;
            let width = (self.last_width - 2.0).max(1.0);
            if let Some(cursor) = self.cursor_point() {
                let x = f32::from(cursor.x);
                self.scroll_left = self.scroll_left.min(x).max(x - width).max(0.0);
            }
            self.scroll_left = self.scroll_left.min((self.max_line_width - width).max(0.0));
            self.scroll_top = 0.0;
            return self.scroll_left != previous;
        }
        let previous = self.scroll_top;
        if self.follow_cursor {
            if let Some(cursor) = self.cursor_point() {
                self.scroll_top = input_scroll_offset_for_cursor(
                    self.scroll_top,
                    f32::from(cursor.y),
                    f32::from(self.line_height),
                    self.content_height,
                    element_height,
                    self.settled_viewport_height,
                );
            }
        }
        self.scroll_top = self.scroll_top.clamp(
            0.0,
            input_max_scroll(
                self.content_height,
                self.settled_viewport_height.unwrap_or(element_height),
            ),
        );
        self.scroll_top != previous
    }
}

impl EventEmitter<ComposerInputEvent> for ComposerInput {}

impl Focusable for ComposerInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EntityInputHandler for ComposerInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self
            .projection
            .normalize_range(self.range_from_utf16(&range_utf16));
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content.get(range)?.to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        self.selected_range = self.projection.normalize_range(self.selected_range.clone());
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if self.marked_range.take().is_some() {
            self.refresh_projection();
            self.needs_measure = true;
            self.last_edit = None;
            cx.emit(ComposerInputEvent::CursorMoved);
            cx.notify();
        }
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only {
            return;
        }
        self.cancel_dictation();
        let single_line_text;
        let new_text = if self.single_line {
            single_line_text = new_text.replace(['\r', '\n'], " ");
            single_line_text.as_str()
        } else {
            new_text
        };
        let range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        let range = self.projection.normalize_range(range);
        self.invalidate_mention_tooltip();

        if self.marked_range.is_none() {
            self.record_edit(&range, new_text);
        }
        self.edit_revision = self.edit_revision.wrapping_add(1);
        self.content =
            self.content[0..range.start].to_owned() + new_text + &self.content[range.end..];
        let cursor = range.start + new_text.len();
        self.selected_range = cursor..cursor;
        self.selection_reversed = false;
        self.caret_affinity = CaretAffinity::Downstream;
        self.preferred_column = None;
        self.marked_range.take();
        self.refresh_projection();
        self.follow_cursor = true;
        self.reset_blink();
        self.needs_measure = true;
        cx.emit(ComposerInputEvent::Edited);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only {
            return;
        }
        self.cancel_dictation();
        let single_line_text;
        let new_text = if self.single_line {
            single_line_text = new_text.replace(['\r', '\n'], " ");
            single_line_text.as_str()
        } else {
            new_text
        };
        let range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        let range = self.projection.normalize_range(range);
        self.invalidate_mention_tooltip();

        if self.marked_range.is_none() {
            self.undo_stack.push(self.snapshot());
            if self.undo_stack.len() > UNDO_LIMIT {
                self.undo_stack.remove(0);
            }
            self.redo_stack.clear();
            self.last_edit = None;
        }
        self.edit_revision = self.edit_revision.wrapping_add(1);
        self.content =
            self.content[0..range.start].to_owned() + new_text + &self.content[range.end..];
        if new_text.is_empty() {
            self.marked_range = None;
        } else {
            self.marked_range = Some(range.start..range.start + new_text.len());
        }
        self.selected_range = new_selected_range_utf16
            .as_ref()
            .map(|r| Self::utf8_offset(new_text, r.start)..Self::utf8_offset(new_text, r.end))
            .map(|new_range| new_range.start + range.start..new_range.end + range.start)
            .unwrap_or_else(|| range.start + new_text.len()..range.start + new_text.len());
        self.selection_reversed = false;
        self.caret_affinity = CaretAffinity::Downstream;
        self.preferred_column = None;
        self.refresh_projection();
        self.follow_cursor = true;
        self.reset_blink();
        self.needs_measure = true;
        cx.emit(ComposerInputEvent::Edited);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self
            .projection
            .normalize_range(self.range_from_utf16(&range_utf16));
        let start = if range.is_empty() && range.start == self.cursor_offset() {
            self.cursor_point()?
        } else {
            self.point_for_index(range.start)?
        };
        let origin = point(
            bounds.left() + start.x - px(self.scroll_left),
            bounds.top() + start.y - px(self.scroll_top),
        );
        Some(Bounds::new(origin, size(px(2.0), self.line_height)))
    }

    fn character_index_for_point(
        &mut self,
        point_in_window: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let index = self.index_for_mouse_position(point_in_window);
        Some(self.offset_to_utf16(index))
    }
}

struct ComposerTextElement {
    input: Entity<ComposerInput>,

    max_content_height: f32,
}

struct MentionPathTooltip {
    path: SharedString,

    annotation: Option<std::sync::Arc<space_proto::annotation::BrowserAnnotation>>,

    activation: u64,
}

impl MentionPathTooltip {
    fn annotation_card(
        annotation: &space_proto::annotation::BrowserAnnotation,
        activation: u64,
        theme: &Theme,
        window: &mut Window,
    ) -> gpui::AnyElement {
        let snippet = annotation.snippet(ANNOTATION_SNIPPET_LINES);
        let tag_len = annotation
            .element
            .find(['#', '.'])
            .unwrap_or(annotation.element.len());
        let (tag, rest) = annotation.element.split_at(tag_len);
        let [_, _, width, height] = annotation.rect;
        let header = div()
            .h(px(ANNOTATION_HEADER_HEIGHT))
            .flex()
            .items_center()
            .gap(px(6.0))
            .px(px(10.0))
            .text_size(px(12.0))
            .child(
                div()
                    .flex()
                    .min_w_0()
                    .truncate()
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.text)
                            .child(SharedString::from(tag.to_owned())),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(theme.text_muted)
                            .child(SharedString::from(rest.to_owned())),
                    ),
            )
            .when(width > 0 || height > 0, |row| {
                row.child(
                    div()
                        .flex_none()
                        .ml_auto()
                        .pl(px(8.0))
                        .text_color(theme.text_faint)
                        .child(SharedString::from(format!("{width} × {height}"))),
                )
            });
        let code = (!snippet.is_empty()).then(|| {
            div()
                .border_t_1()
                .border_color(theme.border)
                .px(px(10.0))
                .py(px(7.0))
                .font_family(theme.font_mono.clone())
                .text_size(px(11.0))
                .line_height(px(16.0))
                .text_color(theme.text_muted)
                .children(snippet.lines().map(|line| {
                    div()
                        .h(px(16.0))
                        .truncate()
                        .child(SharedString::from(line.to_owned()))
                }))
        });
        let card = crate::tooltip::card(theme)
            .h(px(annotation_tooltip_height(annotation)))
            .w(px(360.0))
            .max_w(px(360.0))
            .p_0()
            .gap_0()
            .child(header)
            .children(code);
        crate::tooltip::place(
            motion::fade_quick(("annotation-chip-tooltip", activation), div().child(card)),
            window,
            crate::tooltip::SizeHint::new(360.0, annotation_tooltip_height(annotation)),
        )
    }
}

impl Render for MentionPathTooltip {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx).for_popup();
        if let Some(annotation) = &self.annotation {
            return Self::annotation_card(annotation, self.activation, &theme, window);
        }
        let card = crate::tooltip::card(&theme)
            .max_w(px(480.0))
            .h(px(MENTION_TOOLTIP_HEIGHT))
            .flex()
            .items_center()
            .p_0()
            .px(px(8.0))
            .font_family(theme.font_mono.clone())
            .child(div().min_w_0().truncate().child(self.path.clone()));
        crate::tooltip::place(
            motion::fade_quick(
                ("file-mention-path-tooltip", self.activation),
                div().child(card),
            ),
            window,
            crate::tooltip::SizeHint::new(480.0, MENTION_TOOLTIP_HEIGHT),
        )
    }
}

struct ComposerTextPrepaint {
    cursor: Option<PaintQuad>,

    mention_chips: Vec<(Bounds<Pixels>, Option<ChipIcon>)>,
    mention_hits: Vec<MentionHit>,

    image_chip_hitboxes: Vec<gpui::Hitbox>,
    selection_quads: Vec<PaintQuad>,

    ghost: Option<(Point<Pixels>, SharedString)>,
}

impl IntoElement for ComposerTextElement {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl gpui::Element for ComposerTextElement {
    type RequestLayoutState = ();
    type PrepaintState = ComposerTextPrepaint;

    fn id(&self) -> Option<gpui::ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        _cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.0).into();
        let input = self.input.clone();
        let text_style = window.text_style();
        let max_content = self.max_content_height;
        let layout_id =
            window.request_measured_layout(style, move |known, available, window, cx| {
                let width = known.width.unwrap_or(match available.width {
                    gpui::AvailableSpace::Definite(width) => width,
                    _ => px(320.0),
                });
                let content_height = input.update(cx, |input, cx| {
                    input.layout_text(width, &text_style, window, cx)
                });
                size(width, px(content_height.min(max_content)))
            });
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _state: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let text_style = window.text_style();
        self.input.update(cx, |input, cx| {
            input.layout_text(bounds.size.width, &text_style, window, cx);
            let layout = (bounds.size.width, input.content_height);
            let layout_changed = input.last_notified_layout != Some(layout);
            input.last_notified_layout = Some(layout);
            let scrolled = input.clamp_scroll(f32::from(bounds.size.height));
            input.last_bounds = Some(bounds);
            if scrolled || layout_changed {
                cx.emit(ComposerInputEvent::ViewportChanged);
            }
        });
        let input = self.input.read(cx);
        let paint_bounds = input.paint_bounds(bounds);
        let scroll = px(input.scroll_top);
        let origin = point(bounds.left() - px(input.scroll_left), bounds.top() - scroll);
        let selection_color = Theme::of(cx).selection;
        let caret_color = Theme::of(cx).caret;

        let mut mention_chips = Vec::new();
        let appearance = Theme::of(cx).appearance;
        let mut mention_hits = Vec::new();
        for (mention, display) in &input.projection.mentions {
            let mut first_row = true;
            let target = MentionTooltipTarget {
                range: mention.range.clone(),
                path: if mention.attachment.is_some() {
                    SharedString::from(mention.basename.clone())
                } else {
                    SharedString::from(format!(
                        "{}{}",
                        mention.path,
                        if mention.is_dir() { "/" } else { "" }
                    ))
                },
                attachment: mention.attachment,
                annotation: mention.annotation.clone(),
            };

            let (tooltip_height, tooltip_gap) =
                mention
                    .annotation
                    .as_deref()
                    .map_or((MENTION_TOOLTIP_HEIGHT, 1.0), |annotation| {
                        (
                            annotation_tooltip_height(annotation),
                            ANNOTATION_TOOLTIP_GAP,
                        )
                    });
            let label = chip_pad_ranges(display)[0].end;
            for local_bounds in input.bounds_for_display_range(display.clone()) {
                let row_top = origin.y + local_bounds.origin.y;

                let label_offset = input.chip_label_offset(label, row_top, px(1.5), window);
                let chip_bounds = Bounds::new(
                    point(
                        origin.x + local_bounds.origin.x,
                        row_top + px(1.5) + label_offset,
                    ),
                    size(local_bounds.size.width, local_bounds.size.height - px(3.0)),
                );
                mention_chips.push((
                    chip_bounds,
                    first_row.then(|| chip_icon(mention.kind, &mention.path, appearance)),
                ));
                first_row = false;
                let above_anchor = chip_bounds.top() - px(tooltip_height) - px(tooltip_gap);
                let anchor_y = if above_anchor >= px(0.0) {
                    above_anchor
                } else {
                    chip_bounds.bottom() - px(1.0)
                };
                let visible_bounds = chip_bounds.intersect(&paint_bounds);
                if visible_bounds.size.width == px(0.0) || visible_bounds.size.height == px(0.0) {
                    continue;
                }
                mention_hits.push(MentionHit {
                    target: target.clone(),
                    bounds: visible_bounds,

                    anchor: point(chip_bounds.left(), anchor_y),
                });
            }
        }
        let mut selection_quads = Vec::new();
        let mut cursor = None;
        if input.selected_range.is_empty() || input.display_is_placeholder {
            if let Some(p) = input.cursor_point() {
                cursor = Some(fill(
                    Bounds::new(
                        point(origin.x + p.x, origin.y + p.y),
                        size(px(2.0), input.line_height),
                    ),
                    caret_color,
                ));
            } else if input.display_is_placeholder {
                cursor = Some(fill(
                    Bounds::new(origin, size(px(2.0), input.line_height)),
                    caret_color,
                ));
            }
        } else if let (Some(start), Some(end)) = (
            input.point_for_index(input.selected_range.start),
            input.point_for_display_index_with_affinity(
                input.projection.raw_to_display(input.selected_range.end),
                CaretAffinity::Upstream,
            ),
        ) {
            let lh = input.line_height;
            if start.y == end.y {
                selection_quads.push(fill(
                    Bounds::from_corners(
                        point(origin.x + start.x, origin.y + start.y),
                        point(origin.x + end.x, origin.y + start.y + lh),
                    ),
                    selection_color,
                ));
            } else {
                selection_quads.push(fill(
                    Bounds::from_corners(
                        point(origin.x + start.x, origin.y + start.y),
                        point(bounds.right(), origin.y + start.y + lh),
                    ),
                    selection_color,
                ));
                if end.y > start.y + lh {
                    selection_quads.push(fill(
                        Bounds::from_corners(
                            point(origin.x, origin.y + start.y + lh),
                            point(bounds.right(), origin.y + end.y),
                        ),
                        selection_color,
                    ));
                }
                selection_quads.push(fill(
                    Bounds::from_corners(
                        point(origin.x, origin.y + end.y),
                        point(origin.x + end.x, origin.y + end.y + lh),
                    ),
                    selection_color,
                ));
            }
        }
        let tooltip = input.visible_mention_tooltip();
        if let Some((_target, anchor, _activation, view)) = tooltip {
            let view = view.into();
            let input = self.input.clone();
            window.set_tooltip(AnyTooltip {
                view,
                mouse_position: anchor,
                check_visible_and_update: Rc::new(move |popup, window, cx| {
                    input.update(cx, |input, _| {
                        input.check_mention_tooltip_visibility(popup, window.mouse_position())
                    })
                }),
            });
        }

        let ghost = input
            .ghost
            .clone()
            .filter(|g| {
                !g.is_empty()
                    && !input.display_is_placeholder
                    && input.marked_range.is_none()
                    && input.selected_range.is_empty()
                    && input.cursor_offset() == input.content.len()
            })
            .and_then(|g| {
                input
                    .point_for_index(input.content.len())
                    .map(|p| (point(origin.x + p.x, origin.y + p.y), g))
            });
        let image_chip_hitboxes = mention_hits
            .iter()
            .filter(|hit| input.is_image_chip(&hit.target))
            .map(|hit| window.insert_hitbox(hit.bounds, gpui::HitboxBehavior::Normal))
            .collect();
        ComposerTextPrepaint {
            cursor,
            mention_chips,
            mention_hits,
            image_chip_hitboxes,
            selection_quads,
            ghost,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _state: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        self.input.update(cx, |input, _| {
            input.set_mention_hits(prepaint.mention_hits.clone())
        });
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );
        let input = self.input.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
            if phase == DispatchPhase::Bubble {
                input.update(cx, |input, cx| input.on_mouse_move(event, cx));
            }
        });
        for hitbox in &prepaint.image_chip_hitboxes {
            window.set_cursor_style(CursorStyle::PointingHand, hitbox);
        }

        let (lines, indents, line_height, scroll, scroll_left) =
            self.input.update(cx, |input, _| {
                (
                    std::mem::take(&mut input.last_lines),
                    input.line_indents.clone(),
                    input.line_height,
                    input.scroll_top,
                    input.scroll_left,
                )
            });

        let paint_bounds = self.input.read(cx).paint_bounds(bounds);
        window.with_content_mask(
            Some(gpui::ContentMask {
                bounds: paint_bounds,
            }),
            |window| {
                let theme = Theme::of(cx).clone();
                for (chip, icon) in prepaint.mention_chips.drain(..) {
                    paint_chip(window, chip, icon.as_ref(), &theme, cx);
                }
                for quad in prepaint.selection_quads.drain(..) {
                    window.paint_quad(quad);
                }
                let mut y = bounds.top() - px(scroll);
                for (line_ix, line) in lines.iter().enumerate() {
                    let height = line.size(line_height).height;
                    let indent = indents.get(line_ix).copied().unwrap_or_default();
                    if indent > px(0.0) && !line.wrap_boundaries().is_empty() {
                        for row in 0..=line.wrap_boundaries().len() {
                            let row_bounds = Bounds::new(
                                point(bounds.left(), y + line_height * row),
                                size(bounds.size.width, line_height),
                            );
                            window.with_content_mask(
                                Some(gpui::ContentMask { bounds: row_bounds }),
                                |window| {
                                    let _ = line.paint(
                                        point(
                                            bounds.left() - px(scroll_left)
                                                + if row > 0 { indent } else { px(0.0) },
                                            y,
                                        ),
                                        line_height,
                                        gpui::TextAlign::Left,
                                        Some(bounds),
                                        window,
                                        cx,
                                    );
                                },
                            );
                        }
                    } else {
                        let _ = line.paint(
                            point(bounds.left() - px(scroll_left), y),
                            line_height,
                            gpui::TextAlign::Left,
                            Some(bounds),
                            window,
                            cx,
                        );
                    }
                    y += height;
                }
                if let Some((ghost_origin, ghost)) = prepaint.ghost.take() {
                    let style = window.text_style();
                    let font_size = style.font_size.to_pixels(window.rem_size());
                    let run = TextRun {
                        len: ghost.len(),
                        font: style.font(),
                        color: Theme::of(cx).text_faint,
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let line = window
                        .text_system()
                        .shape_line(ghost, font_size, &[run], None);

                    let _ = line.paint(
                        ghost_origin,
                        line_height,
                        gpui::TextAlign::Left,
                        None,
                        window,
                        cx,
                    );
                }

                if self
                    .input
                    .update(cx, |input, cx| input.caret_shown(window, cx))
                    && let Some(cursor) = prepaint.cursor.take()
                {
                    window.paint_quad(cursor);
                }
            },
        );
        self.input.update(cx, |input, _| {
            input.last_lines = lines;
        });
    }
}

impl Render for ComposerInput {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.mentions_enabled && self.syntax_source != self.content {
            self.syntax_source = self.content.clone();
            self.syntax_spans.clear();
            let source = self.syntax_source.clone();

            self.syntax_task = Some(cx.spawn(async move |input, cx| {
                let (source, spans) = cx
                    .background_executor()
                    .spawn(async move {
                        let spans = composer_markdown::syntax_spans(&source);
                        (source, spans)
                    })
                    .await;
                input
                    .update(cx, |input, cx| {
                        if input.content == source {
                            input.syntax_spans = spans;
                            input.needs_measure = true;
                            cx.notify();
                        }
                    })
                    .ok();
            }));
        }
        let theme = Theme::of(cx);
        let popup_theme = theme.for_popup();
        let theme = if self.key_context == "PaletteSearch"
            || self.accessibility_role == gpui::Role::SearchInput
        {
            &popup_theme
        } else {
            theme
        };
        let text_color = if self.content.is_empty() {
            theme.text_faint
        } else {
            theme.text
        };
        div()
            .id(("composer-input", cx.entity_id()))
            .role(self.accessibility_role)
            .aria_label(self.placeholder.clone())
            .aria_placeholder(self.placeholder.clone())
            .key_context(self.key_context)
            .track_focus(&self.focus_handle)
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::select_home))
            .on_action(cx.listener(Self::select_end))
            .on_action(cx.listener(Self::doc_start))
            .on_action(cx.listener(Self::doc_end))
            .on_action(cx.listener(Self::select_doc_start))
            .on_action(cx.listener(Self::select_doc_end))
            .on_action(cx.listener(Self::word_left))
            .on_action(cx.listener(Self::word_right))
            .on_action(cx.listener(Self::mention_tab))
            .on_action(cx.listener(Self::outdent_list))
            .on_action(cx.listener(Self::select_word_left))
            .on_action(cx.listener(Self::select_word_right))
            .on_action(cx.listener(Self::delete_word_left))
            .on_action(cx.listener(Self::delete_word_right))
            .on_action(cx.listener(Self::delete_to_line_start))
            .on_action(cx.listener(Self::delete_to_line_end))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::newline))
            .on_action(cx.listener(Self::message_newline_or_accept))
            .on_action(cx.listener(Self::modified_submit))
            .on_action(cx.listener(Self::submit))
            .on_action(cx.listener(Self::toggle_dictation_action))
            .on_key_up(cx.listener(Self::on_dictation_key_up))
            .on_modifiers_changed(cx.listener(Self::on_dictation_modifiers))
            .on_action(cx.listener(Self::undo))
            .on_action(cx.listener(Self::redo))
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_down_out(cx.listener(|this, event: &MouseDownEvent, window, _| {
                if event.button == MouseButton::Left && this.focus_handle.is_focused(window) {
                    window.blur();
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_scroll_wheel(cx.listener(Self::on_scroll_wheel))
            .w_full()
            .text_size(crate::typography::ui_rems(self.text_size))
            .line_height(crate::typography::ui_rems(self.configured_line_height))
            .text_color(text_color)
            .font_family(theme.font_sans.clone())
            .child({
                let input = cx.entity();
                let ascent = self.max_ascent;
                crate::edge_fade::edge_faded(
                    INPUT_FADE_BAND,
                    true,
                    true,
                    ComposerTextElement {
                        input: input.clone(),
                        max_content_height: self
                            .viewport_height
                            .unwrap_or(TEXTAREA_MAX - TEXTAREA_PAD_V),
                    },
                )
                .inset_top(ascent - self.overflow_top_padding)
                .fade_overflow_y_with(move |cx| {
                    let input = input.read(cx);
                    let visible_height = input
                        .last_bounds
                        .map_or(0.0, |bounds| f32::from(bounds.size.height));
                    input_overflow_edges(
                        input.content_height,
                        input
                            .settled_viewport_height
                            .unwrap_or(TEXTAREA_MAX - TEXTAREA_PAD_V),
                        visible_height,
                        input.scroll_top,
                    )
                })
            })
    }
}

#[derive(Debug, Clone)]
pub enum ComposerEvent {
    WorkspaceCommand(WorkspaceCommand),

    AnnotationsChanged(Vec<u32>),

    AnnotationHovered(Option<u32>),

    NewThreadTransitionStarted,

    Sent {
        chat_id: String,
        message_id: String,
    },

    WorktreeSetup {
        chat_id: String,
        setup_action: Option<space_proto::ProjectActionRun>,
        setup_error: Option<String>,
    },

    Queued {
        chat_id: String,
        message_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MentionToken {
    pub(crate) range: Range<usize>,
    pub(crate) query: String,
}

fn completion_markdown_end(
    text: &str,
    start: usize,
    cursor: usize,
    mut end: usize,
) -> Option<usize> {
    use pulldown_cmark::{Event, Options, Parser, Tag};
    let needs_quote_boundary = text[..start].ends_with('>');
    let line_start = text[..start].rfind('\n').map_or(0, |at| at + 1);
    let mut paragraph_start = line_start;
    let mut token_is_prose = false;
    let mut quote_boundary = false;
    let parser = Parser::new_ext(text, Options::ENABLE_STRIKETHROUGH);

    if parser
        .reference_definitions()
        .iter()
        .any(|(_, definition)| definition.span.contains(&start))
    {
        return None;
    }
    for (event, range) in parser.into_offset_iter() {
        if !range.contains(&start) {
            continue;
        }
        match event {
            Event::Start(Tag::Link { .. } | Tag::Image { .. }) => return None,
            Event::Start(Tag::Paragraph | Tag::Heading { .. } | Tag::Item) => {
                paragraph_start = range.start;
            }
            Event::Text(_) => token_is_prose = true,
            Event::Start(Tag::BlockQuote(_)) if needs_quote_boundary => {
                let prefix = &text[range.start.max(line_start)..start];
                quote_boundary |= prefix.chars().all(|ch| matches!(ch, '>' | ' ' | '\t'));
            }
            Event::Start(tag @ (Tag::Strong | Tag::Emphasis | Tag::Strikethrough)) => {
                let delimiter = match tag {
                    Tag::Strong => 2,
                    Tag::Emphasis => 1,
                    _ => text[range.clone()]
                        .bytes()
                        .take_while(|byte| *byte == b'~')
                        .count(),
                };
                let closing = range.end.saturating_sub(delimiter);
                if cursor > closing {
                    return None;
                }
                end = end.min(closing);
            }
            _ => {}
        }
    }
    if needs_quote_boundary && !quote_boundary {
        return None;
    }

    if !token_is_prose {
        return None;
    }

    let before = &text[paragraph_start..cursor];
    for (destination, _) in before.rmatch_indices("](") {
        if let Some(label) = before[..destination].rfind('[') {
            let escaped = before[..label]
                .bytes()
                .rev()
                .take_while(|byte| *byte == b'\\')
                .count()
                % 2
                == 1;
            let closing_escaped = before[..destination]
                .bytes()
                .rev()
                .take_while(|byte| *byte == b'\\')
                .count()
                % 2
                == 1;
            if !escaped && !closing_escaped && paragraph_start + destination + 2 <= start {
                let mut depth = 1usize;
                let mut chars = before[destination + 2..].chars();
                while let Some(ch) = chars.next() {
                    match ch {
                        '\\' => {
                            chars.next();
                        }
                        '(' => depth += 1,
                        ')' => {
                            depth = depth.saturating_sub(1);
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                if depth > 0 {
                    return None;
                }
            }
        }
    }
    (!in_code(text, cursor)).then_some(end)
}

pub(crate) fn mention_token(text: &str, cursor: usize) -> Option<MentionToken> {
    if cursor > text.len() || !text.is_char_boundary(cursor) {
        return None;
    }
    let token_start = text[..cursor]
        .char_indices()
        .rev()
        .find_map(|(at, ch)| ch.is_whitespace().then_some(at + ch.len_utf8()))
        .unwrap_or(0);
    let Some(relative_at) = text[token_start..cursor].rfind('@') else {
        return None;
    };
    let at = token_start + relative_at;
    let valid_boundary = at == 0
        || text[..at]
            .chars()
            .next_back()
            .is_some_and(|ch| ch.is_whitespace() || matches!(ch, '(' | '[' | '{' | '>'));
    if text[at + 1..cursor].contains('@') || !valid_boundary {
        return None;
    }
    let closing = text[..at].chars().next_back().and_then(|ch| match ch {
        '(' => Some(')'),
        '[' => Some(']'),
        '{' => Some('}'),
        _ => None,
    });
    let end = text[cursor..]
        .char_indices()
        .find_map(|(offset, ch)| {
            (ch.is_whitespace() || Some(ch) == closing).then_some(cursor + offset)
        })
        .unwrap_or(text.len());
    if closing.is_some_and(|ch| text[at + 1..cursor].contains(ch)) {
        return None;
    }
    let end = completion_markdown_end(text, at, cursor, end)?;
    Some(MentionToken {
        range: at..end,
        query: text[at + 1..cursor].to_string(),
    })
}

fn slash_token(text: &str, cursor: usize) -> Option<MentionToken> {
    invocation_token(text, cursor, '/')
}

fn invocation_token(text: &str, cursor: usize, prefix: char) -> Option<MentionToken> {
    if cursor > text.len() || !text.is_char_boundary(cursor) {
        return None;
    }
    let start = text[..cursor]
        .char_indices()
        .rev()
        .find(|(_, c)| c.is_whitespace() || matches!(c, '(' | '[' | '{' | '>'))
        .map_or(0, |(i, c)| i + c.len_utf8());
    if !text[start..cursor].starts_with(prefix) {
        return None;
    }
    let query = &text[start + 1..cursor];
    let name_grapheme = |grapheme: &str| {
        grapheme.chars().next().is_some_and(char::is_alphanumeric)
            || matches!(grapheme, "-" | "_" | ":" | ".")
    };
    if !query.graphemes(true).all(name_grapheme)
        || (prefix == '$' && query.starts_with(char::is_numeric))
    {
        return None;
    }

    let end = text[start + 1..]
        .grapheme_indices(true)
        .find_map(|(offset, grapheme)| (!name_grapheme(grapheme)).then_some(start + 1 + offset))
        .unwrap_or(text.len());
    if text.get(end..end + 1) == Some("/") {
        return None;
    }
    let end = completion_markdown_end(text, start, cursor, end)?;
    Some(MentionToken {
        range: start..end,
        query: query.to_string(),
    })
}

fn pasted_reference_tokens(text: &str, pasted: Range<usize>) -> Vec<(char, MentionToken)> {
    if text.len() > 256 * 1024 || text.get(pasted.clone()).is_none() {
        return Vec::new();
    }
    let mut tokens = Vec::new();
    let mut attempts = 0;
    for (relative, prefix) in text[pasted.clone()].char_indices() {
        if !matches!(prefix, '@' | '$' | '/') {
            continue;
        }
        let start = pasted.start + relative;
        let mut end = start + 1;
        for ch in text[end..].chars() {
            if !(ch.is_alphanumeric()
                || matches!(ch, '_' | '-' | '.' | ':')
                || (prefix == '@' && ch == '/'))
            {
                break;
            }
            end += ch.len_utf8();
        }
        if end > pasted.end {
            continue;
        }

        if text[end..].starts_with(['@', '=', '\\'])
            || text[end..]
                .strip_prefix(['?', '#'])
                .is_some_and(|tail| tail.chars().next().is_some_and(|ch| !ch.is_whitespace()))
        {
            continue;
        }
        while end > start + 1 && matches!(text.as_bytes()[end - 1], b'.' | b':') {
            end -= 1;
        }
        if end == start + 1 {
            continue;
        }

        if attempts == 32 {
            break;
        }
        attempts += 1;
        let token = if prefix == '@' {
            mention_token(text, end)
        } else {
            invocation_token(text, end, prefix)
        };
        if let Some(mut token) = token.filter(|token| token.range.start == start) {
            token.range.end = end;
            token.query = text[start + 1..end].to_owned();
            tokens.push((prefix, token));
        }
    }
    tokens
}

fn completion_trigger(
    text: &str,
    cursor: usize,
    preferences: crate::settings::SkillCompletionSettings,
) -> (Option<MentionToken>, bool, bool, bool) {
    let skill_token = preferences
        .dollar
        .then(|| invocation_token(text, cursor, '$'))
        .flatten();
    let skill = skill_token.is_some();
    let include_skills = skill || !preferences.separate_from_slash;
    let token = skill_token.or_else(|| slash_token(text, cursor));
    let commands_allowed = token.is_some() && !skill;
    (token, skill, include_skills, commands_allowed)
}

fn skill_display_name(name: &str) -> String {
    name.rsplit(':')
        .next()
        .unwrap_or(name)
        .split(|c: char| c == '-' || c == '_' || c.is_whitespace())
        .filter(|word| !word.is_empty())
        .map(|word| {
            let mut chars = word.chars();
            let first = chars.next().unwrap();
            first.to_uppercase().collect::<String>() + &chars.as_str().to_lowercase()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceCommand {
    Model,
    New,
    Resume,
    Settings,
    Diff,
    Files,
    Terminal,
    Rename,
    Stop,
}

impl WorkspaceCommand {
    fn catalog() -> &'static [(Self, &'static str, &'static str, bool)] {
        &[
            (
                Self::Model,
                "model",
                "Space: choose agent, model, and reasoning",
                false,
            ),
            (Self::New, "new", "Space: start a new conversation", false),
            (
                Self::Resume,
                "resume",
                "Space: search and open conversations",
                false,
            ),
            (Self::Settings, "settings", "Space: open settings", false),
            (Self::Diff, "diff", "Space: open changes", true),
            (Self::Files, "files", "Space: open project files", true),
            (Self::Terminal, "terminal", "Space: open a terminal", true),
            (
                Self::Rename,
                "rename",
                "Space: rename this conversation",
                true,
            ),
            (Self::Stop, "stop", "Space: stop the active run", true),
        ]
    }
}

fn with_workspace_commands(
    mut rows: Vec<InvocationCandidate>,
    in_chat: bool,
) -> Vec<InvocationCandidate> {
    rows.retain(|row| row.workspace_command.is_none());
    for &(command, name, description, needs_chat) in WorkspaceCommand::catalog() {
        if needs_chat && !in_chat {
            continue;
        }

        let mut name = name.to_string();
        while rows.iter().any(|row| row.name == name) {
            name = format!("space:{name}");
        }
        rows.push(InvocationCandidate {
            invocation: space_proto::invocation::Invocation::Command { name: name.clone() },
            name,
            description: description.into(),
            input_hint: None,
            workspace_command: Some(command),
        });
    }
    rows
}

fn workspace_command_for_text(
    text: &str,
    rows: &[InvocationCandidate],
) -> Option<WorkspaceCommand> {
    let end = text.trim_end().len();
    let token = slash_token(text, end)?;
    if !text[..token.range.start].trim().is_empty() {
        return None;
    }
    rows.iter()
        .find(|row| row.name == token.query)?
        .workspace_command
}

#[derive(Debug, Clone)]
struct InvocationCandidate {
    workspace_command: Option<WorkspaceCommand>,
    name: String,
    description: String,
    input_hint: Option<String>,
    invocation: space_proto::invocation::Invocation,
}

fn invocation_insertion(
    invocation: &space_proto::invocation::Invocation,
    supported: bool,
) -> String {
    if !supported
        && matches!(
            invocation,
            space_proto::invocation::Invocation::Command { .. }
        )
    {
        invocation.prompt_text()
    } else {
        invocation.link()
    }
}

fn references_require_update(text: &str, supported: bool) -> bool {
    !supported
        && (!space_proto::invocation::invocation_links(text).is_empty()
            || !space_proto::file_mentions::file_mention_links(text).is_empty())
}

#[derive(Debug, Clone, Default)]
struct SlashState {
    token: Option<MentionToken>,

    filtered: Vec<usize>,
    active: Option<usize>,

    harness: Option<HarnessId>,

    catalog_context: String,
    context: String,
    skill: bool,
    supported: bool,
    request: u64,
    loading: bool,
    error: Option<SharedString>,
    dismissed: Option<(Range<usize>, String)>,
}

#[derive(Debug, Clone, Default)]
struct FileMentionState {
    context: String,
    token: Option<MentionToken>,
    results: Vec<FileSearchMatch>,
    active: Option<usize>,
    request: u64,
    loading: bool,

    error: Option<SharedString>,

    dismissed: Option<(Range<usize>, String)>,
}

fn mention_response_is_current(state: &FileMentionState, request: u64) -> bool {
    state.request == request && state.token.is_some()
}

fn mention_error_message(err: &RpcError) -> SharedString {
    match err {
        RpcError::UnknownMethod(_) => {
            "The session's device runs an older space — update it to search its files".into()
        }
        RpcError::Transport(_) | RpcError::Closed => "The session's device is unreachable".into(),
        RpcError::BadParams(_) | RpcError::Capability(_) | RpcError::Failed(_) => {
            "File search failed".into()
        }
    }
}

fn invocation_candidates(
    commands: Vec<SlashCommand>,
    skills: Vec<space_proto::invocation::Skill>,
) -> Vec<InvocationCandidate> {
    use space_proto::invocation::{
        valid_invocation_name, valid_skill_command_name, valid_skill_path,
    };

    let skills: Vec<_> = skills
        .into_iter()
        .filter(|skill| {
            valid_invocation_name(&skill.name)
                && valid_skill_path(&skill.path)
                && skill
                    .command
                    .as_ref()
                    .is_none_or(|command| valid_skill_command_name(&command.name))
        })
        .collect();
    let skill_commands: std::collections::HashSet<_> = skills
        .iter()
        .filter_map(|skill| skill.command.as_ref().map(|command| command.name.as_str()))
        .collect();
    let commands: Vec<_> = commands
        .into_iter()
        .filter(|command| {
            valid_invocation_name(&command.name) && !skill_commands.contains(command.name.as_str())
        })
        .collect();
    commands
        .into_iter()
        .map(|c| InvocationCandidate {
            workspace_command: None,
            input_hint: c.input_hint,
            name: c.name.clone(),
            description: c.description,
            invocation: space_proto::invocation::Invocation::Command { name: c.name },
        })
        .chain(
            skills
                .into_iter()
                .filter(|s| s.enabled)
                .map(|s| InvocationCandidate {
                    workspace_command: None,
                    input_hint: None,
                    name: s.name.clone(),
                    description: if space_proto::invocation::native_skill_identity(&s.path) {
                        s.description.clone()
                    } else {
                        format!("{} — {}", s.description, s.path)
                    },
                    invocation: space_proto::invocation::Invocation::Skill {
                        name: s.name,
                        path: s.path,
                        command: s.command,
                    },
                }),
        )
        .collect()
}

fn merge_invocation_results(
    commands: Result<Vec<SlashCommand>, RpcError>,
    skills: Result<Option<Vec<space_proto::invocation::Skill>>, RpcError>,
    skill_only: bool,
) -> Result<(Vec<InvocationCandidate>, bool, Option<SharedString>), RpcError> {
    match (commands, skills) {
        (Ok(commands), Ok(skills)) => {
            let supported = !skill_only || skills.is_some();
            Ok((
                invocation_candidates(commands, skills.unwrap_or_default()),
                supported,
                None,
            ))
        }
        (Ok(commands), Err(error)) if !skill_only && !commands.is_empty() => Ok((
            invocation_candidates(commands, vec![]),
            true,
            Some(slash_error_message(&error, true)),
        )),
        (Err(error), Ok(Some(skills))) if skills.iter().any(|skill| skill.enabled) => Ok((
            invocation_candidates(vec![], skills),
            true,
            Some(slash_error_message(&error, false)),
        )),
        (Err(error), _) | (_, Err(error)) => Err(error),
    }
}

fn slash_error_message(err: &RpcError, skill: bool) -> SharedString {
    match err {
        RpcError::UnknownMethod(_) => {
            if skill {
                "Skills require an updated engine. Restart Space after updating.".into()
            } else {
                "Commands require an updated engine. Restart Space after updating.".into()
            }
        }
        RpcError::Transport(_) | RpcError::Closed => "The session's device is unreachable".into(),
        RpcError::BadParams(_) | RpcError::Capability(_) | RpcError::Failed(_) => {
            if skill {
                "Couldn't load this agent's skills".into()
            } else {
                "Couldn't load this agent's commands".into()
            }
        }
    }
}

pub struct Composer {
    pub(crate) state: Entity<AppState>,
    pub(crate) input: Entity<ComposerInput>,

    pub(crate) queue_edit_draft: Option<(String, Vec<StagedAttachment>, Vec<CapturedAppshot>)>,

    queue_edit_attachment_draft: Option<AttachmentDraft>,

    pickers: Entity<Pickers>,

    drafts: HashMap<String, String>,

    pub(crate) attachments: HashMap<String, Vec<StagedAttachment>>,
    attachment_drafts: HashMap<String, AttachmentDraft>,

    pub(crate) appshots: HashMap<String, Vec<CapturedAppshot>>,
    appshot_entrances: HashMap<String, Instant>,

    preview: Option<attachments::PreviewImage>,

    preview_focus: FocusHandle,

    preview_focus_pending: bool,

    picker_task: Option<Task<()>>,
    mention_task: Option<Task<()>>,
    mention: FileMentionState,
    slash_task: Option<Task<()>>,
    slash: SlashState,

    slash_cache: HashMap<String, Vec<InvocationCandidate>>,

    slash_scroll: gpui::ScrollHandle,

    mention_scroll: gpui::ScrollHandle,

    popup_bar: crate::popover::MenuScrollbarState,
    pub(crate) current_key: String,
    sending: bool,

    launching_new_chat: bool,
    pub(crate) failure: Option<SharedString>,

    failure_key: Option<String>,
    wizard: Option<Wizard>,
    wizard_focus: FocusHandle,

    answered_requests: HashSet<String>,
    advance_task: Option<Task<()>>,
    send_task: Option<Task<()>>,

    pub(crate) editing_queued: Option<String>,

    pub(crate) queue_edit_lease_id: Option<String>,
    pub(crate) queue_edit_base_text_hash: Option<String>,
    pub(crate) queue_edit_chat_id: Option<String>,
    pub(crate) queue_edit_instance_id: String,
    pub(crate) queue_edit_pending_id: Option<String>,
    pub(crate) queue_edit_finishing: bool,
    pub(crate) queue_edit_task: Option<Task<()>>,
    pub(crate) queue_edit_renew_task: Option<Task<()>>,

    pub(crate) focus_pending: bool,
    dictation_hold: Option<DictationHold>,

    pub(crate) queue_drag: Option<crate::queue::QueueDragState>,
    pub(crate) queue_scroll: gpui::ScrollHandle,
    pub(crate) queue_full_preview: Option<Task<()>>,
    pub(crate) queue_previews: HashMap<(String, String), crate::queue::QueuePreview>,

    pub(crate) queue_removing: HashSet<String>,

    pub(crate) todo_cache: crate::todo_panel::TodoCache,
    pub(crate) todo_panels: HashMap<String, crate::todo_panel::TodoPanelState>,
    pub(crate) todo_scroll: gpui::ScrollHandle,

    pub(crate) background_trays: HashMap<String, crate::background_tray::BackgroundTrayState>,
    pub(crate) background_tick: Option<gpui::Task<()>>,
    pub(crate) background_scroll: gpui::ScrollHandle,
    pub(crate) background_output_scroll: gpui::ScrollHandle,

    queue_shortcut_revealed: bool,

    annotation_marks: Vec<u32>,

    action_task: Option<Task<()>>,

    interrupting: HashSet<String>,
    interrupt_tasks: HashMap<String, Task<()>>,

    expanded_mode: bool,

    flip_epoch: u64,

    compact_capacity: f32,

    expanded_anchor: f32,

    last_seen_width: f32,

    last_available_width: Option<f32>,

    width_changed_at: Option<Instant>,
    settle_task: Option<Task<()>>,

    flip_morph: Option<FlipMorph>,

    last_rendered_height: f32,
    #[cfg(test)]
    model_bounds: Rc<std::cell::Cell<Option<Bounds<Pixels>>>>,
    dock_frame: Option<crate::composer_dock::DockFrame>,
    dock_reflow: crate::composer_dock::DockReflow,

    dock_height_changed: bool,
    dock_clearance_correction: f32,
    surface_bounds: crate::new_thread_background_mask::SurfaceBounds,
    last_target_height: f32,
    height_morph: Option<FlipMorph>,

    morph_clock: Instant,

    route_snap_until: Option<Instant>,
    _observe: Subscription,
    _pickers_observe: Subscription,

    account_usage: Entity<crate::account_usage::AccountUsage>,

    side_chat: bool,
    _picker_focus: Subscription,
    _input_events: Subscription,
    _dictation_events: Subscription,
    dictation_activation: Option<Subscription>,
    dictation_blur: Option<Subscription>,
    dictation_focus: FocusHandle,

    voice_last: Option<VoiceFrame>,
    voice_tween: VoiceTween,
}

impl EventEmitter<ComposerEvent> for Composer {}

impl Composer {
    pub(crate) fn set_dock_frame(
        &mut self,
        frame: crate::composer_dock::DockFrame,
        cx: &mut Context<Self>,
    ) {
        let changed = self.dock_frame != Some(frame);
        self.dock_height_changed |= self
            .dock_frame
            .is_none_or(|previous| previous.amount != frame.amount);
        self.dock_frame = Some(frame);
        if frame.active {
            self.flip_morph = None;
            self.height_morph = None;
        }
        if changed {
            cx.notify();
        }
    }

    pub(crate) fn dock_clearance_correction(&self) -> f32 {
        self.dock_clearance_correction
    }

    pub(crate) fn surface_bounds(&self) -> crate::new_thread_background_mask::SurfaceBounds {
        self.surface_bounds.clone()
    }

    pub fn pickers(&self) -> &Entity<Pickers> {
        &self.pickers
    }

    pub fn set_available_width(&mut self, width: f32, cx: &mut Context<Self>) {
        let composer_width = width.max(0.0);
        if composer_width_changed(self.last_available_width, composer_width) {
            self.last_available_width = Some(composer_width);

            cx.notify();
        }
    }

    pub(crate) fn set_queue_shortcut_revealed(&mut self, revealed: bool, cx: &mut Context<Self>) {
        if self.queue_shortcut_revealed != revealed {
            self.queue_shortcut_revealed = revealed;
            cx.notify();
        }
    }

    pub fn new(state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, cx| {
            this.input.update(cx, |input, _| input.cancel_dictation());
            this.release_queue_previews(cx);
        })
        .detach();
        let input = cx.new(|cx| {
            let mut input =
                ComposerInput::with_context("Do anything…", MESSAGE_COMPOSER_CONTEXT, cx);
            input.enable_mentions();
            input.copies_transcript_selection = true;
            input
        });
        let pickers = cx.new(|cx| Pickers::new(state.clone(), cx));
        let account_usage = cx.new(|cx| crate::account_usage::AccountUsage::new(state.clone(), cx));

        let pickers_observe = cx.observe(&pickers, |this, _, cx| {
            this.on_input_edited(cx);
            cx.notify();
        });
        let picker_focus = cx.subscribe(
            &pickers,
            |this: &mut Self, _, _: &crate::pickers::ReturnComposerFocus, cx| {
                this.focus_pending = true;
                cx.notify();
            },
        );
        let observe = cx.observe(&state, |this: &mut Self, _, cx| this.on_state_changed(cx));
        let input_events = cx.subscribe(&input, |this: &mut Self, _, event, cx| match event {
            ComposerInputEvent::Submitted => this.on_submit(cx),
            ComposerInputEvent::ModifiedSubmitted => this.on_modified_submit(cx),
            ComposerInputEvent::Edited => {
                this.sync_annotation_marks(cx);
                this.on_input_edited(cx)
            }
            ComposerInputEvent::CursorMoved => this.on_input_edited(cx),
            ComposerInputEvent::ViewportChanged => cx.notify(),

            ComposerInputEvent::MentionNavigate(delta) => {
                if this.slash.token.is_some() {
                    this.move_slash(*delta, cx)
                } else {
                    this.move_mention(*delta, cx)
                }
            }
            ComposerInputEvent::MentionAccept => {
                if this.slash.token.is_some() {
                    this.accept_slash(cx)
                } else {
                    this.accept_mention(cx)
                }
            }
            ComposerInputEvent::MentionDismiss => {
                if this.slash.token.is_some() {
                    this.dismiss_slash(cx)
                } else {
                    this.dismiss_mention(cx)
                }
            }
            ComposerInputEvent::OpenAttachment(index) => this.open_attachment(*index, cx),
            ComposerInputEvent::AnnotationHovered(number) => {
                cx.emit(ComposerEvent::AnnotationHovered(*number))
            }
            ComposerInputEvent::PastedImages(images) => {
                let images = images.clone();
                this.stage_in_background(
                    move || {
                        images
                            .into_iter()
                            .map(attachments::stage_clipboard_image)
                            .map(Ok)
                            .collect()
                    },
                    cx,
                );
            }
            ComposerInputEvent::PastedPaths(paths) => this.add_paths(paths.clone(), cx),
            ComposerInputEvent::PastedText { range, revision } => {
                this.resolve_pasted_references(range.clone(), *revision, cx);
            }
        });
        cx.observe_global::<crate::settings::SettingsStore>(|this, cx| {
            if !crate::settings::current(cx).dictation_enabled {
                this.input.update(cx, |input, _| input.cancel_dictation());
            }
            this.on_input_edited(cx);
        })
        .detach();
        let dictation_events = cx.subscribe(&input, |this: &mut Self, _, event, cx| match event {
            DictationInputEvent::Press => this.press_dictation(HoldSource::Key, cx),
            DictationInputEvent::Release => this.release_dictation(HoldSource::Key, cx),
            DictationInputEvent::Changed => cx.notify(),
            DictationInputEvent::Submit(generation) => {
                if this.input.read(cx).dictation.generation == *generation
                    && composer_has_content(
                        this.input.read(cx).text(),
                        this.staged().len() + this.staged_appshots().len(),
                        this.staged_comments(cx).len(),
                    )
                {
                    this.on_submit(cx);
                }
            }
        });
        let current_key = state.read(cx).selected_chat.clone().unwrap_or_default();
        let mut composer = Self {
            state,
            input,
            queue_edit_draft: None,
            queue_edit_attachment_draft: None,
            pickers,
            drafts: HashMap::new(),
            attachments: HashMap::new(),
            attachment_drafts: HashMap::new(),
            appshots: HashMap::new(),
            appshot_entrances: HashMap::new(),
            preview: None,
            preview_focus: cx.focus_handle(),
            preview_focus_pending: false,
            picker_task: None,
            mention_task: None,
            mention: FileMentionState::default(),
            slash_task: None,
            slash: SlashState::default(),
            slash_cache: HashMap::new(),
            slash_scroll: gpui::ScrollHandle::new(),
            mention_scroll: gpui::ScrollHandle::new(),
            popup_bar: crate::popover::MenuScrollbarState::default(),
            current_key,
            sending: false,
            launching_new_chat: false,
            failure: None,
            wizard: None,
            wizard_focus: cx.focus_handle(),
            answered_requests: HashSet::new(),
            failure_key: None,
            action_task: None,
            advance_task: None,
            send_task: None,
            interrupting: HashSet::new(),
            interrupt_tasks: HashMap::new(),
            editing_queued: None,
            queue_edit_lease_id: None,
            queue_edit_base_text_hash: None,
            queue_edit_chat_id: None,
            queue_edit_instance_id: uuid::Uuid::new_v4().to_string(),
            queue_edit_pending_id: None,
            queue_edit_finishing: false,
            queue_edit_task: None,
            queue_edit_renew_task: None,
            focus_pending: true,
            dictation_hold: None,
            queue_drag: None,
            queue_scroll: gpui::ScrollHandle::new(),
            queue_full_preview: None,
            queue_previews: HashMap::new(),
            queue_removing: HashSet::new(),
            todo_cache: Default::default(),
            todo_panels: HashMap::new(),
            todo_scroll: gpui::ScrollHandle::new(),
            background_trays: HashMap::new(),
            background_tick: None,
            background_scroll: gpui::ScrollHandle::new(),
            background_output_scroll: gpui::ScrollHandle::new(),
            queue_shortcut_revealed: false,
            annotation_marks: Vec::new(),
            expanded_mode: false,
            flip_epoch: 0,
            compact_capacity: 0.0,
            expanded_anchor: 0.0,
            last_seen_width: 0.0,
            last_available_width: None,
            width_changed_at: None,
            settle_task: None,
            flip_morph: None,
            last_rendered_height: 0.0,
            #[cfg(test)]
            model_bounds: Default::default(),
            dock_frame: None,
            dock_reflow: Default::default(),
            dock_height_changed: false,
            dock_clearance_correction: 0.0,
            surface_bounds: Default::default(),
            last_target_height: 0.0,
            height_morph: None,
            morph_clock: Instant::now(),
            route_snap_until: None,
            _observe: observe,
            _pickers_observe: pickers_observe,
            account_usage,
            side_chat: false,
            _picker_focus: picker_focus,
            _input_events: input_events,
            _dictation_events: dictation_events,
            dictation_activation: None,
            dictation_blur: None,
            dictation_focus: cx.focus_handle(),
            voice_last: None,
            voice_tween: VoiceTween::default(),
        };

        if let Ok(spec) = std::env::var("SPACE_ATTACH") {
            let staged: Vec<StagedAttachment> = spec
                .split(',')
                .filter(|s| !s.trim().is_empty())
                .filter_map(|path| {
                    match attachments::stage_file(std::path::Path::new(path.trim())) {
                        Ok(att) => Some(att),
                        Err(err) => {
                            tracing::warn!(%path, error = %err, "SPACE_ATTACH stage failed");
                            None
                        }
                    }
                })
                .collect();
            if std::env::var("SPACE_ATTACH_PREVIEW").is_ok_and(|v| v == "1")
                && let Some(first) = staged.first()
            {
                composer.preview = first
                    .image()
                    .map(|image| attachments::PreviewImage::new(first.name.clone(), image.clone()));
                composer.preview_focus_pending = true;
            }
            if !staged.is_empty() {
                let key = composer.current_key.clone();
                composer.adopt_staged_attachments(key, staged, cx);
            }
        }
        composer
    }

    pub fn open_model_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pickers
            .update(cx, |pickers, cx| pickers.open_model_menu(window, cx));
    }

    pub fn is_sending(&self) -> bool {
        self.sending
    }

    pub(crate) fn can_edit_queue_in_composer(&self) -> bool {
        !self.sending && self.wizard.is_none()
    }

    pub(crate) fn staged(&self) -> &[StagedAttachment] {
        self.attachments
            .get(&self.current_key)
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }

    fn tiled_attachments<'a>(&'a self, cx: &App) -> Vec<&'a StagedAttachment> {
        let chipped: Vec<u32> = self
            .input
            .read(cx)
            .projection
            .mentions
            .iter()
            .filter_map(|(link, _)| link.attachment)
            .collect();
        self.staged()
            .iter()
            .filter(|att| att.mention.is_none_or(|index| !chipped.contains(&index)))
            .collect()
    }

    pub(crate) fn queue_preview_limit(&self) -> usize {
        if self.last_available_width.unwrap_or(COMPOSER_MAX_WIDTH) < 520.0 {
            1
        } else {
            2
        }
    }

    fn open_attachment(&mut self, index: u32, cx: &mut Context<Self>) {
        let Some((name, image)) = self
            .staged()
            .iter()
            .filter(|att| att.mention == Some(index))
            .find_map(|att| Some((att.name.clone(), att.image()?.clone())))
        else {
            return;
        };
        let preview = attachments::PreviewImage::new(name, image);
        preview.viewer.reset();
        self.preview = Some(preview);
        self.preview_focus_pending = true;
        cx.notify();
    }

    pub(crate) fn show_queue_image(
        &mut self,
        preview: attachments::PreviewImage,
        cx: &mut Context<Self>,
    ) {
        self.preview = Some(preview);
        self.preview_focus_pending = true;
        cx.notify();
    }

    pub(crate) fn staged_appshots(&self) -> &[CapturedAppshot] {
        self.appshots
            .get(&self.current_key)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn stage_appshot(&mut self, appshot: CapturedAppshot, cx: &mut Context<Self>) {
        self.stage_appshot_for(self.current_key.clone(), appshot, cx);
    }

    pub fn stage_appshot_for(
        &mut self,
        key: String,
        appshot: CapturedAppshot,
        cx: &mut Context<Self>,
    ) -> bool {
        let staged_bytes = self
            .appshots
            .get(&key)
            .into_iter()
            .flatten()
            .map(|shot| shot.screenshot.bytes().len() as u64)
            .sum::<u64>();
        let saved_bytes = self
            .queue_edit_draft
            .as_ref()
            .filter(|_| key == self.current_key)
            .map(|(_, _, shots)| {
                shots
                    .iter()
                    .map(|shot| shot.screenshot.bytes().len() as u64)
                    .sum::<u64>()
            })
            .unwrap_or_default();
        let staged_bytes = staged_bytes.saturating_add(saved_bytes);
        let incoming = appshot.screenshot.bytes().len() as u64;
        if incoming > attachments::MAX_ATTACHMENT_BYTES
            || staged_bytes.saturating_add(incoming) > appshots::MAX_STAGED_APPSHOT_BYTES
        {
            self.failure = Some(
                "Remove an Appshot before adding another (96 MB staged Appshot limit).".into(),
            );
            self.failure_key = Some(key);
            cx.notify();
            return false;
        }
        self.appshot_entrances
            .retain(|_, start| start.elapsed().as_secs_f32() < motion::speed_scale());
        if !motion::reduced_motion(cx) {
            self.appshot_entrances
                .insert(appshot.id.clone(), Instant::now());
        }

        if self.queue_edit_finishing && key == self.current_key {
            if let Some((_, _, saved_appshots)) = &mut self.queue_edit_draft {
                saved_appshots.push(appshot);
            } else {
                self.appshots.entry(key).or_default().push(appshot);
            }
        } else {
            self.appshots.entry(key).or_default().push(appshot);
        }
        self.failure = None;
        self.failure_key = None;
        cx.notify();
        true
    }

    pub fn show_appshot_error(&mut self, message: String, cx: &mut Context<Self>) {
        self.show_error(message, cx);
    }

    pub(crate) fn set_side_chat(&mut self, cx: &mut Context<Self>) {
        self.side_chat = true;
        cx.notify();
    }

    fn current_link_notice(&self, cx: &App) -> Option<LinkNotice> {
        let draft = self.has_draft(cx);
        let state = self.state.read(cx);
        let now = crate::state::clock_now();
        let link = state
            .selected_chat
            .as_deref()
            .map(|id| state.chat_link_at(id, now))
            .unwrap_or(crate::state::ChatLink::LIVE);
        let intent = draft
            || !state.queue.is_empty()
            || state
                .selected_chat
                .as_deref()
                .is_some_and(|id| state.send_pending(id, now));
        link_notice(link, intent, state.transcript_loading(now).is_some())
    }

    pub(crate) fn has_draft(&self, cx: &App) -> bool {
        composer_has_content(
            self.input.read(cx).text(),
            self.staged().len() + self.staged_appshots().len(),
            self.staged_comments(cx).len(),
        )
    }

    #[cfg(test)]
    pub(crate) fn failure(&self) -> Option<&SharedString> {
        self.failure.as_ref()
    }

    pub(crate) fn visible_failure(&self) -> Option<SharedString> {
        self.failure.clone().filter(|_| {
            self.failure_key
                .as_ref()
                .is_none_or(|key| *key == self.current_key)
        })
    }

    pub(crate) fn show_error(&mut self, message: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.failure = Some(message.into());
        self.failure_key = Some(self.current_key.clone());
        cx.notify();
    }

    fn stage_in_background(
        &mut self,
        stage: impl FnOnce() -> Vec<Result<StagedAttachment, String>> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let key = self.current_key.clone();
        cx.spawn(async move |this, cx| {
            let results = cx.background_executor().spawn(async move { stage() }).await;
            this.update(cx, |this, cx| {
                let mut staged = Vec::new();
                let mut refused = Vec::new();
                for result in results {
                    match result {
                        Ok(att) => staged.push(att),
                        Err(message) => refused.push(message),
                    }
                }
                if !refused.is_empty() {
                    this.failure = Some(refused.join(" ").into());
                    this.failure_key = Some(key.clone());
                }
                if !staged.is_empty() && !this.queue_edit_finishing {
                    this.adopt_staged_attachments(key, staged, cx);
                    this.focus_pending = true;
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn add_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.stage_in_background(
            move || {
                paths
                    .iter()
                    .map(|path| attachments::stage_file(path))
                    .collect()
            },
            cx,
        );
    }

    pub(crate) fn add_browser_annotation(
        &mut self,
        annotation: space_proto::annotation::BrowserAnnotation,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<u32> {
        let number = self
            .input
            .update(cx, |input, cx| input.insert_annotation(annotation, cx));
        if number.is_some() && focus {
            let handle = self.input.read(cx).focus_handle.clone();
            window.focus(&handle, cx);
        }
        cx.notify();
        number
    }

    fn sync_annotation_marks(&mut self, cx: &mut Context<Self>) {
        let text = self.input.read(cx).text();
        let marks: Vec<u32> = if text.contains(space_proto::annotation::ANNOTATION_SCHEME) {
            space_proto::annotation::annotation_links(text)
                .into_iter()
                .map(|(_, annotation)| annotation.index)
                .collect()
        } else {
            Vec::new()
        };
        if marks != self.annotation_marks {
            self.annotation_marks = marks.clone();
            cx.emit(ComposerEvent::AnnotationsChanged(marks));
        }
    }

    pub(crate) fn add_workspace_path(
        &mut self,
        path: &str,
        is_directory: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let inserted = self.input.update(cx, |input, cx| {
            input.insert_dropped_mention(path, is_directory, cx)
        });
        if inserted {
            self.reset_mention(None, cx);
            self.reset_slash(None, cx);
            let focus = self.input.read(cx).focus_handle.clone();
            window.focus(&focus, cx);
            cx.notify();
        }
    }

    pub(crate) fn add_chat_mention(
        &mut self,
        chat_id: &str,
        title: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(link) = space_proto::chat_mentions::chat_mention_link(chat_id, title) else {
            return;
        };
        let inserted = self
            .input
            .update(cx, |input, cx| input.insert_reference(&link, cx));
        if inserted {
            self.reset_mention(None, cx);
            self.reset_slash(None, cx);
            let focus = self.input.read(cx).focus_handle.clone();
            window.focus(&focus, cx);
            cx.notify();
        }
    }

    fn next_attachment_index(&mut self, key: &str, text: &str) -> u32 {
        let held = self
            .attachments
            .get(key)
            .into_iter()
            .flatten()
            .filter_map(|att| att.mention)
            .max();
        let mentioned = space_proto::attachment_mentions::attachment_mention_indices(text)
            .into_iter()
            .max();
        let draft = self.attachment_drafts.entry(key.to_string()).or_default();
        draft.next = draft
            .next
            .max(held.unwrap_or(0))
            .max(mentioned.unwrap_or(0))
            + 1;
        draft.next
    }

    fn adopt_staged_attachments(
        &mut self,
        key: String,
        mut staged: Vec<StagedAttachment>,
        cx: &mut Context<Self>,
    ) {
        if key != self.current_key {
            self.attachments.entry(key).or_default().extend(staged);
            return;
        }
        let text = self.input.read(cx).text().to_string();
        let mut links = Vec::with_capacity(staged.len());
        let mut indices = Vec::with_capacity(staged.len());
        for att in &mut staged {
            let index = self.next_attachment_index(&key, &text);
            let file_name = match att.image() {
                Some(image) => {
                    att.name = attachments::ensure_extension(
                        &space_proto::attachment_mentions::image_label(index),
                        image.format,
                    );
                    None
                }
                None => Some(att.name.as_str()),
            };
            links.push(space_proto::attachment_mentions::attachment_mention_link(
                index, file_name,
            ));
            indices.push(index);
        }

        let mentioned = self
            .input
            .update(cx, |input, cx| input.insert_reference(&links.join(" "), cx));
        if mentioned {
            for (att, index) in staged.iter_mut().zip(indices) {
                att.mention = Some(index);
            }
        }
        self.attachments.entry(key).or_default().extend(staged);
        self.sync_attachment_chips(cx);
        cx.notify();
    }

    fn sync_attachment_chips(&mut self, cx: &mut Context<Self>) {
        let attachments: HashMap<u32, Option<std::sync::Arc<gpui::Image>>> = self
            .staged()
            .iter()
            .filter_map(|att| att.mention.map(|index| (index, att.image().cloned())))
            .collect();
        let scope = self.current_key.clone();
        self.input.update(cx, |input, cx| {
            input.set_attachment_chips(&scope, attachments, cx)
        });
    }

    fn reconcile_attachment_mentions(&mut self, cx: &mut Context<Self>) {
        if self.wizard.is_none() && !self.queue_edit_finishing {
            let mentioned = space_proto::attachment_mentions::attachment_mention_indices(
                self.input.read(cx).text(),
            );
            let is_mentioned =
                |att: &StagedAttachment| att.mention.is_none_or(|index| mentioned.contains(&index));
            let key = self.current_key.clone();
            let draft = self.attachment_drafts.entry(key.clone()).or_default();
            let (restored, mut stash): (Vec<_>, Vec<_>) = std::mem::take(&mut draft.unstaged)
                .into_iter()
                .partition(is_mentioned);
            let (mut kept, dropped): (Vec<_>, Vec<_>) = self
                .attachments
                .remove(&key)
                .unwrap_or_default()
                .into_iter()
                .partition(is_mentioned);
            let changed = !restored.is_empty() || !dropped.is_empty();
            kept.extend(restored);
            kept.sort_by_key(|att| att.mention.unwrap_or(0));
            stash.extend(dropped);
            draft.unstaged = stash;
            if !kept.is_empty() {
                self.attachments.insert(key, kept);
            }
            if changed {
                cx.notify();
            }
        }
        self.sync_attachment_chips(cx);
    }

    pub(crate) fn displace_attachment_draft(&mut self) {
        self.queue_edit_attachment_draft = Some(
            self.attachment_drafts
                .remove(&self.current_key)
                .unwrap_or_default(),
        );
    }

    pub(crate) fn restore_attachment_draft(&mut self) {
        if let Some(draft) = self.queue_edit_attachment_draft.take() {
            self.attachment_drafts
                .insert(self.current_key.clone(), draft);
        }
    }

    fn remove_attachment(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.queue_edit_finishing {
            return;
        }
        let mut mention = None;
        if let Some(list) = self.attachments.get_mut(&self.current_key) {
            if let Some(at) = list.iter().position(|a| a.id == id) {
                let removed = list.remove(at);
                if let Some(index) = removed.mention {
                    mention = Some(index);

                    self.attachment_drafts
                        .entry(self.current_key.clone())
                        .or_default()
                        .unstaged
                        .push(removed);
                }
            }
            if list.is_empty() {
                self.attachments.remove(&self.current_key);
            }
        }
        if let Some(index) = mention {
            self.input
                .update(cx, |input, cx| input.remove_attachment_chips(index, cx));
        }
        self.sync_attachment_chips(cx);
        cx.notify();
    }

    fn restore_failed_appshots(
        &mut self,
        sent: &[CapturedAppshot],
        failed_key: &str,
        restore_key: &str,
    ) {
        if sent.is_empty() {
            return;
        }
        let mut merged = sent.to_vec();
        for key in [failed_key, restore_key] {
            for shot in self.appshots.remove(key).unwrap_or_default() {
                if !merged.iter().any(|existing| existing.id == shot.id) {
                    merged.push(shot);
                }
            }
        }
        self.appshots.insert(restore_key.to_string(), merged);
    }

    fn remove_appshot(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.queue_edit_finishing {
            return;
        }
        if let Some(list) = self.appshots.get_mut(&self.current_key) {
            list.retain(|appshot| appshot.id != id);
            if list.is_empty() {
                self.appshots.remove(&self.current_key);
            }
        }
        cx.notify();
    }

    pub fn purge_chat(&mut self, chat_id: &str, cx: &mut Context<Self>) {
        self.attachments.remove(chat_id);
        self.attachment_drafts.remove(chat_id);
        self.appshots.remove(chat_id);
        self.state.update(cx, |state, _| {
            state.purge_review_comments(chat_id);
        });
    }

    fn staged_comments(&self, cx: &App) -> Vec<crate::comments::ReviewComment> {
        self.state
            .read(cx)
            .review_comments(&self.current_key)
            .to_vec()
    }

    fn render_comments_chip(&self, theme: &Theme, cx: &App) -> Option<gpui::Div> {
        let count = self.staged_comments(cx).len();
        if count == 0 {
            return None;
        }
        Some(
            div()
                .flex()
                .flex_row()
                .px(px(STRIP_PAD_X))
                .pt(px(STRIP_PAD_TOP))
                .child(crate::badges::render(
                    "composer-comments",
                    &crate::badges::MessageBadge {
                        icon: crate::icons::CHAT_ROUND_LINE,
                        label: crate::comments::chip_label(count).into(),

                        details: Vec::new(),
                    },
                    theme,
                )),
        )
    }

    fn render_attachment_strip(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let staged = self.tiled_attachments(cx);
        if staged.is_empty() {
            return None;
        }
        let mut strip = div()
            .w_full()
            .flex_none()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap(px(STRIP_GAP))
            .px(px(STRIP_PAD_X))
            .pt(px(STRIP_PAD_TOP));
        for (ix, att) in staged.iter().enumerate() {
            let group: SharedString = format!("composer-att-{}", att.id).into();
            let remove_id = att.id.clone();
            let remove_label: SharedString = format!("Remove {}", att.name).into();
            strip = strip.child(
                div()
                    .group(group.clone())
                    .flex_none()
                    .relative()
                    .child(self.attachment_tile(att, ix, cx))
                    .child(crate::frost::layered(
                        div()
                            .id(("composer-att-remove", ix))
                            .absolute()
                            .top(px(-6.0))
                            .right(px(-6.0))
                            .size(px(18.0))
                            .rounded_full()
                            .bg(theme.bg)
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .shadow_sm()
                            .opacity(0.0)
                            .group_hover(group, |s| s.opacity(1.0))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.remove_attachment(&remove_id, cx);
                            }))
                            .tooltip(crate::settings::widgets::text_tooltip(remove_label.clone()))
                            .child(
                                crate::icons::icon(crate::icons::CLOSE_CIRCLE)
                                    .size(px(14.0))
                                    .text_color(theme.text_muted),
                            ),
                    )),
            );
        }
        Some(strip)
    }

    fn attachment_tile(
        &self,
        att: &StagedAttachment,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let frame = div()
            .id(("composer-att-thumb", ix))
            .size(px(STRIP_THUMB))
            .rounded(px(8.0))
            .overflow_hidden()
            .border_1()
            .border_color(crate::theme::hairline(0.10));
        let Some(image) = att.image() else {
            let theme = Theme::of(cx);
            return frame
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(3.0))
                .px(px(4.0))
                .child(
                    crate::file_icons::icon(
                        crate::file_icons::FileIconIdentity::file(&att.name),
                        theme.appearance,
                    )
                    .size(px(24.0)),
                )
                .child(
                    div()
                        .w_full()
                        .truncate()
                        .text_center()
                        .text_size(px(10.0))
                        .text_color(theme.text_muted)
                        .child(SharedString::from(att.name.clone())),
                )
                .into_any_element();
        };
        let preview = attachments::PreviewImage::new(att.name.clone(), image.clone());
        frame
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                preview.viewer.reset();
                this.preview = Some(preview.clone());
                this.preview_focus_pending = true;
                cx.notify();
            }))
            .child(
                img(image.clone())
                    .w(px(STRIP_THUMB - 2.0))
                    .h(px(STRIP_THUMB - 2.0))
                    .rounded(px(7.0))
                    .object_fit(ObjectFit::Cover),
            )
            .into_any_element()
    }

    fn render_appshot_strip(
        &self,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let appshots = self.staged_appshots();
        if appshots.is_empty() {
            return None;
        }
        let mut strip = div()
            .id("composer-appshots-strip")
            .flex()
            .flex_row()
            .gap(px(STRIP_GAP))
            .px(px(STRIP_PAD_X))
            .pt(px(STRIP_PAD_TOP))
            .overflow_x_scroll();
        let max_image_width = self.last_available_width.unwrap_or(COMPOSER_MAX_WIDTH)
            - 2.0 * Theme::SPACE_LG
            - 2.0
            - 2.0 * STRIP_PAD_X
            - 2.0 * APPSHOT_IMAGE_INSET;
        for (ix, appshot) in appshots.iter().enumerate() {
            let Some(screenshot) = appshot.screenshot.image().cloned() else {
                continue;
            };
            let group: SharedString = format!("composer-appshot-{}", appshot.id).into();
            let preview = crate::attachments::PreviewImage::new(
                appshot.screenshot.name.clone(),
                screenshot.clone(),
            );
            let preview_on_key = preview.clone();
            let preview_on_a11y = preview.clone();
            let composer_for_preview = cx.entity().downgrade();
            let remove_id = appshot.id.clone();
            let remove_on_key_id = remove_id.clone();
            let remove_on_a11y_id = remove_id.clone();
            let composer_for_remove = cx.entity().downgrade();
            let source: SharedString = appshot
                .window_title
                .as_deref()
                .filter(|title| !title.trim().is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| appshot.app_name.clone())
                .into();
            let preview_label: SharedString = format!("Preview {source}").into();
            let remove_label: SharedString = format!("Remove {source}").into();
            let preview_aria = preview_label.clone();
            let remove_aria = remove_label.clone();
            let (image_width, image_height) =
                appshot_contained_size(appshot.screenshot_dimensions, max_image_width);
            let tile_width = (image_width + 2.0 * APPSHOT_IMAGE_INSET).max(APPSHOT_TILE_MIN_WIDTH);
            let mut card = div()
                .id(("composer-appshot", ix))
                .group(group.clone())
                .relative()
                .w(px(tile_width))
                .h(px(APPSHOT_TILE_HEIGHT))
                .flex_none()
                .flex()
                .flex_col()
                .items_center()
                .rounded(px(14.0))
                .overflow_hidden()
                .cursor_pointer()
                .hover(|style| style.bg(crate::theme::ink(0.045)))
                .tooltip(crate::settings::widgets::text_tooltip(
                    preview_label.clone(),
                ))
                .role(gpui::Role::Button)
                .aria_label(preview_aria)
                .tab_index(0)
                .focus_visible(|style| {
                    style
                        .bg(crate::theme::ink(0.06))
                        .border_1()
                        .border_color(theme.accent)
                })
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                        cx.stop_propagation();
                        preview_on_key.viewer.reset();
                        this.preview = Some(preview_on_key.clone());
                        this.preview_focus_pending = true;
                        cx.notify();
                    }
                }))
                .on_a11y_action(gpui::AccessibleAction::Click, move |_, _, cx| {
                    composer_for_preview
                        .update(cx, |this, cx| {
                            preview_on_a11y.viewer.reset();
                            this.preview = Some(preview_on_a11y.clone());
                            this.preview_focus_pending = true;
                            cx.notify();
                        })
                        .ok();
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    preview.viewer.reset();
                    this.preview = Some(preview.clone());
                    this.preview_focus_pending = true;
                    cx.notify();
                }))
                .child(
                    div()
                        .id(("composer-appshot-preview", ix))
                        .w(px(tile_width))
                        .h(px(APPSHOT_PREVIEW_HEIGHT))
                        .relative()
                        .flex_none()
                        .flex()
                        .items_end()
                        .justify_center()
                        .overflow_hidden()
                        .rounded(px(12.0))
                        .child(
                            div()
                                .w(px(image_width))
                                .h(px(image_height))
                                .flex_none()
                                .overflow_hidden()
                                .rounded(px(4.0))
                                .shadow_sm()
                                .child(crate::edge_fade::edge_faded(
                                    44.0,
                                    false,
                                    true,
                                    img(screenshot)
                                        .w(px(image_width))
                                        .h(px(image_height))
                                        .object_fit(ObjectFit::Contain),
                                )),
                        ),
                )
                .child(
                    div()
                        .mt(px(20.0))
                        .max_w(px(tile_width - 20.0))
                        .truncate()
                        .text_center()
                        .text_size(px(12.5))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(theme.text)
                        .child(source),
                );
            if let Some(icon) = &appshot.app_icon {
                card = card.child(crate::frost::layered(
                    div()
                        .absolute()
                        .top(px(APPSHOT_PREVIEW_HEIGHT - 22.0))
                        .left(px((tile_width - 28.0) / 2.0))
                        .size(px(28.0))
                        .rounded(px(7.0))
                        .bg(theme.bg)
                        .border_1()
                        .border_color(theme.border)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            img(icon.clone())
                                .size(px(24.0))
                                .rounded(px(5.0))
                                .object_fit(ObjectFit::Contain),
                        ),
                ));
            }
            card = card.child(crate::frost::layered(
                div()
                    .id(("composer-appshot-remove", ix))
                    .absolute()
                    .top(px(6.0))
                    .right(px(6.0))
                    .size(px(22.0))
                    .rounded_full()
                    .bg(theme.bg.opacity(0.92))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .shadow_sm()
                    .opacity(0.0)
                    .group_hover(group, |style| style.opacity(1.0))
                    .tooltip(crate::settings::widgets::text_tooltip(remove_label.clone()))
                    .role(gpui::Role::Button)
                    .aria_label(remove_aria)
                    .tab_index(0)
                    .focus_visible(|style| style.opacity(1.0).border_1().border_color(theme.accent))
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                        if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                            cx.stop_propagation();
                            this.remove_appshot(&remove_on_key_id, cx);
                        }
                    }))
                    .on_a11y_action(gpui::AccessibleAction::Click, move |_, _, cx| {
                        composer_for_remove
                            .update(cx, |this, cx| {
                                this.remove_appshot(&remove_on_a11y_id, cx);
                            })
                            .ok();
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.remove_appshot(&remove_id, cx);
                    }))
                    .child(
                        crate::icons::icon(crate::icons::CLOSE_CIRCLE)
                            .size(px(15.0))
                            .text_color(theme.text_muted),
                    ),
            ));

            if let Some(start) = self.appshot_entrances.get(&appshot.id) {
                let raw = (start.elapsed().as_secs_f32() / (0.24 * motion::speed_scale()))
                    .clamp(0.0, 1.0);
                if raw < 1.0 && !motion::reduced_motion(cx) {
                    let progress =
                        motion::MotionSpec::new(240, motion::EASE_OUT_EXPO).progress(raw);
                    card = card.opacity(progress).top(px(8.0 * (1.0 - progress)));
                    window.request_animation_frame();
                }
            }
            strip = strip.child(card);
        }
        Some(strip.into_any_element())
    }

    fn open_file_picker(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach".into()),
        });
        self.picker_task = Some(cx.spawn(async move |this, cx| {
            let result = rx.await;
            this.update(cx, |composer, cx| {
                if let Ok(Ok(Some(paths))) = result {
                    composer.add_paths(paths, cx);
                }

                composer.focus_pending = true;
                cx.notify();
            })
            .ok();
        }));
    }

    fn sync_mention_controls(&mut self, cx: &mut Context<Self>) {
        let open = self.mention.token.is_some() || self.slash.token.is_some();
        let has_selection = if self.slash.token.is_some() {
            self.slash.active.is_some()
        } else {
            self.mention.active.is_some()
        };
        self.input.update(cx, |input, cx| {
            input.set_mention_controls(open, has_selection, cx)
        });
    }

    fn reset_mention(&mut self, dismissed: Option<(Range<usize>, String)>, cx: &mut Context<Self>) {
        let request = self.mention.request.wrapping_add(1);
        self.mention_task = None;
        self.mention = FileMentionState {
            context: self.mention.context.clone(),
            request,
            dismissed,
            ..FileMentionState::default()
        };
        self.sync_mention_controls(cx);
    }

    fn completion_workspace_params(&self, cx: &App) -> Option<serde_json::Value> {
        let state = self.state.read(cx);
        if let Some(chat) = state.selected_chat_row() {
            let chat_id = chat
                .parent_chat_id
                .as_deref()
                .filter(|_| state.side_chat_unsaved())
                .unwrap_or(&chat.id);
            Some(serde_json::json!({
                "chatId": chat_id,

                "cwd": chat.cwd,
            }))
        } else if let Some(space) = state.selected_space_row() {
            let mut params = serde_json::json!({
                "spaceId": space.id,
                "cwd": space.path,
            });
            if let crate::pickers::CheckoutPlan::ReuseWorktree { path, .. } =
                self.pickers.read(cx).checkout_plan()
            {
                params["path"] = path.into();
            }
            Some(params)
        } else {
            None
        }
    }

    fn file_search_params(&self, query: &str, cx: &App) -> Option<serde_json::Value> {
        let mut params = self.completion_workspace_params(cx)?;
        params["query"] = query.into();
        Some(params)
    }

    fn catalog_params(&self, cx: &App) -> serde_json::Value {
        let mut params = self
            .completion_workspace_params(cx)
            .unwrap_or_else(|| serde_json::json!({}));

        params["harness"] = serde_json::json!(self.pickers.read(cx).resolved(cx).harness);
        params
    }

    fn completion_connection_context(&self, cx: &App) -> String {
        let state = self.state.read(cx);
        let engine = state
            .engine()
            .map(|engine| engine.client() as *const _ as usize);
        format!(
            "{engine:?}:{:?}:{:?}",
            state.connection, state.connectivity.state
        )
    }

    fn resolve_pasted_references(
        &mut self,
        range: Range<usize>,
        revision: u64,
        cx: &mut Context<Self>,
    ) {
        let original = self.input.read(cx).text().to_owned();
        let tokens = pasted_reference_tokens(&original, range.clone());
        if tokens.is_empty() {
            return;
        }
        let params = self.catalog_params(cx);
        let file_params = self.file_search_params("", cx);
        if !self.state.read(cx).engine().is_some_and(|engine| {
            engine
                .engine_info()
                .supports(capabilities::COMPOSER_REFERENCES_V1)
        }) {
            return;
        }
        let harness = self.pickers.read(cx).resolved(cx).harness;
        let preferences =
            crate::settings::current(cx).skill_completion(harness.unwrap_or(HarnessId::Codex));
        let Some(engine) = self.state.read(cx).engine().cloned() else {
            return;
        };
        let context = format!(
            "{}:{params}:{preferences:?}",
            self.completion_connection_context(cx)
        );
        cx.spawn(async move |this, cx| {
            let mut candidates = Vec::new();
            if tokens.iter().any(|(prefix, _)| *prefix != '@') && harness.is_some() {
                let commands = async {
                    engine
                        .client()
                        .call(methods::LIST_COMMANDS, params.clone())
                        .await
                        .ok()
                        .and_then(|v| serde_json::from_value::<Vec<SlashCommand>>(v).ok())
                        .unwrap_or_default()
                };
                let skills = async {
                    engine
                        .client()
                        .call(methods::LIST_SKILLS, params.clone())
                        .await
                        .ok()
                        .and_then(|v| {
                            serde_json::from_value::<Option<Vec<space_proto::invocation::Skill>>>(v)
                                .ok()
                        })
                        .flatten()
                        .unwrap_or_default()
                };
                let (commands, skills) = futures::join!(commands, skills);
                candidates = invocation_candidates(commands, skills);
            }
            let mut replacements = Vec::new();
            let mut files = HashMap::new();
            for (prefix, token) in tokens {
                if this
                    .update(cx, |this, cx| this.input.read(cx).edit_revision != revision)
                    .unwrap_or(true)
                {
                    return;
                }
                let replacement = if prefix == '@' {
                    if !files.contains_key(&token.query) {
                        let Some(mut search) = file_params.clone() else {
                            continue;
                        };
                        search["query"] = token.query.clone().into();
                        let results = engine
                            .client()
                            .call(methods::SEARCH_FILES, search)
                            .await
                            .ok()
                            .and_then(|v| serde_json::from_value::<Vec<FileSearchMatch>>(v).ok())
                            .unwrap_or_default();
                        let exact: Vec<_> = results
                            .into_iter()
                            .filter(|file| {
                                file.path.trim_end_matches('/') == token.query.trim_end_matches('/')
                                    && local_path_is_safe(&file.path)
                            })
                            .collect();
                        files.insert(
                            token.query.clone(),
                            (exact.len() == 1)
                                .then(|| local_file_link(&exact[0].path, exact[0].is_dir)),
                        );
                    }
                    files.get(&token.query).cloned().flatten()
                } else if prefix == '$' && !preferences.dollar {
                    None
                } else {
                    let exact: Vec<_> = candidates
                        .iter()
                        .filter(|candidate| {
                            candidate.invocation.prefix() == prefix && candidate.name == token.query
                        })
                        .collect();
                    (exact.len() == 1).then(|| exact[0].invocation.link())
                };
                if let Some(replacement) = replacement {
                    replacements.push((token.range, replacement));
                }
            }
            if replacements.is_empty() {
                return;
            }
            this.update(cx, |this, cx| {
                let harness = this.pickers.read(cx).resolved(cx).harness;
                let preferences = crate::settings::current(cx)
                    .skill_completion(harness.unwrap_or(HarnessId::Codex));
                let current = format!(
                    "{}:{}:{preferences:?}",
                    this.completion_connection_context(cx),
                    this.catalog_params(cx)
                );
                if current != context {
                    return;
                }
                this.input.update(cx, |input, cx| {
                    input.apply_pasted_references(&original, range.end, revision, replacements, cx);
                });
            })
            .ok();
        })
        .detach();
    }

    fn on_input_edited(&mut self, cx: &mut Context<Self>) {
        self.reconcile_attachment_mentions(cx);
        if self.wizard.is_some() {
            if self.mention.token.is_some() || self.mention_task.is_some() {
                self.reset_mention(None, cx);
            }
            if self.slash.token.is_some() || self.slash_task.is_some() {
                self.reset_slash(None, cx);
            }
            return;
        }
        let input = self.input.read(cx);
        if !input.selected_range.is_empty() || input.marked_range.is_some() {
            if self.mention.token.is_some() {
                self.reset_mention(None, cx);
            }
            if self.slash.token.is_some() {
                self.reset_slash(None, cx);
            }
            return;
        }
        let (text, cursor) = (input.text().to_string(), input.cursor_offset());
        self.update_slash(&text, cursor, cx);
        let token = mention_token(&text, cursor);
        let context = self
            .file_search_params("", cx)
            .map(|params| format!("{}:{params}", self.completion_connection_context(cx)))
            .unwrap_or_default();
        if self.mention.context != context {
            self.reset_mention(None, cx);
            self.mention.context = context;
        }
        let still_dismissed = token.as_ref().is_some_and(|token| {
            self.mention
                .dismissed
                .as_ref()
                .is_some_and(|(range, value)| {
                    token.range == *range && text.get(range.clone()) == Some(value.as_str())
                })
        });
        if still_dismissed {
            self.mention.token = None;
            self.mention_task = None;
            self.sync_mention_controls(cx);
            cx.notify();
            return;
        }
        self.mention.dismissed = None;
        if token == self.mention.token {
            self.sync_mention_controls(cx);
            cx.notify();
            return;
        }
        self.mention.request = self.mention.request.wrapping_add(1);
        self.mention_task = None;

        let refining = self.mention.token.is_some() && token.is_some();
        self.mention.token = token.clone();
        if !refining {
            self.mention.results.clear();
            self.mention.active = (!self.mention_attachment_matches().is_empty()).then_some(0);

            crate::popover::reset_menu_scroll(&self.mention_scroll, &mut self.popup_bar);
        }
        self.mention.error = None;
        self.mention.loading = token.is_some();
        self.sync_mention_controls(cx);
        let Some(token) = token else {
            cx.notify();
            return;
        };
        let Some(engine) = self.state.read(cx).engine().cloned() else {
            self.mention.loading = false;
            cx.notify();
            return;
        };
        let Some(params) = self.file_search_params(&token.query, cx) else {
            self.mention.loading = false;
            cx.notify();
            return;
        };
        let request = self.mention.request;
        self.mention_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(80))
                .await;
            let mut result = engine
                .client()
                .call(methods::SEARCH_FILES, params.clone())
                .await;
            if matches!(result, Err(RpcError::Transport(_)) | Err(RpcError::Closed)) {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                result = engine.client().call(methods::SEARCH_FILES, params).await;
            }
            this.update(cx, |composer, cx| {
                if !mention_response_is_current(&composer.mention, request) {
                    return;
                }
                composer.mention.loading = false;
                match result {
                    Ok(value) => match serde_json::from_value::<Vec<FileSearchMatch>>(value) {
                        Ok(mut results) => {
                            results.retain(|result| local_path_is_safe(&result.path));
                            composer.mention.error = None;
                            composer.mention.active = (!results.is_empty()
                                || !composer.mention_attachment_matches().is_empty())
                            .then_some(0);
                            composer.mention.results = results;

                            crate::popover::reset_menu_scroll(
                                &composer.mention_scroll,
                                &mut composer.popup_bar,
                            );
                        }
                        Err(err) => tracing::warn!(%err, "file mention response decode failed"),
                    },
                    Err(err) => {
                        tracing::warn!(%err, "file mention search failed");
                        composer.mention.results.clear();
                        composer.mention.active =
                            (!composer.mention_attachment_matches().is_empty()).then_some(0);
                        composer.mention.error = Some(mention_error_message(&err));
                    }
                }
                composer.sync_mention_controls(cx);
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn move_mention(&mut self, delta: isize, cx: &mut Context<Self>) {
        let rows = self.mention_attachment_matches().len() + self.mention.results.len();
        self.mention.active = crate::popover::menu_step(self.mention.active, rows, delta);
        if let Some(active) = self.mention.active {
            self.mention_scroll.scroll_to_item(active);
        }
        self.sync_mention_controls(cx);
        cx.notify();
    }

    fn dismiss_mention(&mut self, cx: &mut Context<Self>) {
        let dismissed = self.mention.token.as_ref().and_then(|token| {
            self.input
                .read(cx)
                .text()
                .get(token.range.clone())
                .map(|text| (token.range.clone(), text.to_string()))
        });
        self.reset_mention(dismissed, cx);
        cx.notify();
    }

    fn mention_attachment_matches(&self) -> Vec<AttachmentRow> {
        let Some(token) = self.mention.token.as_ref() else {
            return Vec::new();
        };
        let normalize = |text: &str| -> String {
            text.chars()
                .filter(|c| !c.is_whitespace())
                .flat_map(char::to_lowercase)
                .collect()
        };
        let wanted = normalize(&token.query);
        let mut rows: Vec<_> = self
            .staged()
            .iter()
            .filter_map(|att| {
                let index = att.mention?;
                let label = if att.image().is_some() {
                    space_proto::attachment_mentions::image_label(index)
                } else {
                    att.name.clone()
                };
                normalize(&label).contains(&wanted).then(|| AttachmentRow {
                    index,
                    label,
                    image: att.image().cloned(),
                })
            })
            .collect();
        rows.sort_by_key(|row| row.index);
        rows
    }

    fn accept_mention(&mut self, cx: &mut Context<Self>) {
        let Some(token) = self.mention.token.clone() else {
            return;
        };
        let rows = self.mention_attachment_matches();
        let Some(active) = self.mention.active else {
            return;
        };
        if let Some(row) = rows.get(active) {
            let link = space_proto::attachment_mentions::attachment_mention_link(
                row.index,
                row.image.is_none().then_some(row.label.as_str()),
            );
            self.input.update(cx, |input, cx| {
                input.replace_mention_link(token.range, &link, cx)
            });
        } else if let Some(result) = self.mention.results.get(active - rows.len()) {
            let (path, is_dir) = (result.path.clone(), result.is_dir);
            self.input.update(cx, |input, cx| {
                input.replace_mention(token.range, &path, is_dir, cx)
            });
        } else {
            return;
        }
        self.reset_mention(None, cx);
        cx.notify();
    }

    fn render_file_mention_popup(
        &mut self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let theme = &theme.for_popup();
        let token = self.mention.token.as_ref()?;
        let mut card = crate::popover::completion_card(theme)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    window.focus(&this.input.focus_handle(cx), cx);
                }),
            )
            .on_mouse_down_out(cx.listener(|this, _, _, cx| this.dismiss_mention(cx)));
        let attachment_rows = self.mention_attachment_matches();
        if self.mention.loading && self.mention.results.is_empty() && attachment_rows.is_empty() {
            card = card.child(crate::popover::skeleton_rows(
                "file-mention-loading",
                theme,
                3,
                cx.entity_id(),
                cx,
            ));
        } else if let Some(error) = self
            .mention
            .error
            .clone()
            .filter(|_| attachment_rows.is_empty())
        {
            card = card.child(
                div()
                    .px(px(12.0))
                    .py(px(10.0))
                    .text_size(crate::typography::ui_rems(12.0))
                    .text_color(theme.danger_muted)
                    .child(error),
            );
        } else if self.mention.results.is_empty() && attachment_rows.is_empty() {
            card = card.child(
                div()
                    .px(px(12.0))
                    .py(px(10.0))
                    .text_size(crate::typography::ui_rems(12.0))
                    .text_color(theme.text_muted)
                    .child(if token.query.is_empty() {
                        "No files available"
                    } else {
                        "No matching files"
                    }),
            );
        } else {
            let mut rows: Vec<gpui::AnyElement> =
                Vec::with_capacity(attachment_rows.len() + self.mention.results.len());

            for (ix, row) in attachment_rows.iter().enumerate() {
                let selected = self.mention.active == Some(ix);
                let (icon, detail) = match &row.image {
                    Some(image) => (
                        img(image.clone())
                            .size(px(16.0))
                            .rounded(px(3.0))
                            .object_fit(ObjectFit::Cover)
                            .into_any_element(),
                        "Attached image",
                    ),
                    None => (
                        crate::file_icons::icon(
                            crate::file_icons::FileIconIdentity::file(&row.label),
                            theme.appearance,
                        )
                        .size(px(16.0))
                        .into_any_element(),
                        "Attached file",
                    ),
                };
                rows.push(
                    crate::popover::menu_row(
                        theme,
                        selected,
                        format!("attachment-mention-result-{ix}"),
                    )
                    .id(("attachment-mention-result", ix))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.mention.active = Some(ix);
                        this.accept_mention(cx);
                    }))
                    .child(crate::popover::completion_row_content(
                        theme,
                        icon,
                        row.label.clone().into(),
                        detail.into(),
                    ))
                    .into_any_element(),
                );
            }
            let attachment_count = attachment_rows.len();
            for (file_ix, result) in self.mention.results.iter().enumerate() {
                let ix = attachment_count + file_ix;
                let selected = self.mention.active == Some(ix);
                let (directory, name) = match result.path.rsplit_once('/') {
                    Some((directory, name)) => (directory.to_string(), name.to_string()),
                    None => (String::new(), result.path.clone()),
                };
                rows.push(
                    crate::popover::menu_row(theme, selected, format!("file-mention-result-{ix}"))
                        .id(("file-mention-result", ix))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.mention.active = Some(ix);
                            this.accept_mention(cx);
                        }))
                        .child(crate::popover::completion_row_content(
                            theme,
                            crate::file_icons::icon(
                                if result.is_dir {
                                    crate::file_icons::FileIconIdentity::directory(
                                        &result.path,
                                        false,
                                    )
                                } else {
                                    crate::file_icons::FileIconIdentity::file(&result.path)
                                },
                                theme.appearance,
                            )
                            .size(px(16.0))
                            .into_any_element(),
                            name.into(),
                            directory.into(),
                        ))
                        .into_any_element(),
                );
            }

            card = card.child(
                crate::popover::menu_scroll_host("mention-scroll-host")
                    .on_hover(cx.listener(Self::on_popup_list_hover))
                    .child(crate::popover::completion_list(
                        "mention-list",
                        &self.mention_scroll,
                        rows,
                    ))
                    .children(crate::popover::rail(self, "mention-scrollbar", theme, cx)),
            );
        }
        Some(crate::popover::full_width_menu_above(
            "file-mention-popup",
            card.into_any_element(),
            None,
        ))
    }

    fn render_input_with_completion(&self) -> gpui::Div {
        div().relative().child(self.input.clone())
    }

    fn update_slash(&mut self, text: &str, cursor: usize, cx: &mut Context<Self>) {
        let harness = self.pickers.read(cx).resolved(cx).harness;
        let preferences =
            crate::settings::current(cx).skill_completion(harness.unwrap_or(HarnessId::Codex));
        let (token, skill, include_skills, commands_allowed) =
            completion_trigger(text, cursor, preferences);
        if token.is_none() {
            self.reset_slash(None, cx);
            return;
        }
        let params = self.catalog_params(cx);
        let catalog_context = format!(
            "{preferences:?}:{}:{params}",
            self.completion_connection_context(cx),
        );
        let context = format!(
            "{}:{include_skills}:{commands_allowed}:{catalog_context}",
            if skill { "skill" } else { "command" },
        );
        let context_changed = self.slash.context != context;
        if !context_changed
            && token.as_ref().is_some_and(|token| {
                self.slash.dismissed.as_ref().is_some_and(|(range, value)| {
                    token.range == *range && text.get(range.clone()) == Some(value.as_str())
                })
            })
        {
            return;
        }
        if !context_changed && token == self.slash.token {
            return;
        }
        let refresh_catalog = context_changed || self.slash.token.is_none();
        self.slash.dismissed = None;
        if context_changed {
            self.slash.request = self.slash.request.wrapping_add(1);
            self.slash_task = None;
            self.slash.loading = false;
            if self.slash.catalog_context != catalog_context {
                self.slash_cache.clear();
            } else if self.slash.error.is_some() || !self.slash.supported {
                self.slash_cache.remove(&self.slash.context);
            }
        }
        self.slash.catalog_context = catalog_context;
        self.slash.context = context.clone();
        self.slash.harness = harness;
        self.slash.skill = skill;
        if context_changed {
            self.slash.supported = true;
        }
        self.slash.token = token;
        if context_changed {
            self.slash.error = None;
        }
        if harness.is_none() && !skill && commands_allowed {
            self.slash_cache.insert(
                context.clone(),
                with_workspace_commands(vec![], self.state.read(cx).selected_chat.is_some()),
            );
        }
        if harness.is_none()
            || (self.slash_cache.contains_key(&context) && !refresh_catalog)
            || self.slash.loading
        {
            self.refilter_slash(cx);
            return;
        }
        let Some(engine) = self.state.read(cx).engine().cloned() else {
            if !skill && commands_allowed {
                self.slash_cache.insert(
                    context,
                    with_workspace_commands(vec![], self.state.read(cx).selected_chat.is_some()),
                );
                self.slash.error = Some("Agent command discovery requires a connection".into());
                self.refilter_slash(cx);
            }
            return;
        };
        self.slash.request = self.slash.request.wrapping_add(1);
        let request = self.slash.request;
        self.slash.loading = true;
        self.slash.error = None;
        self.refilter_slash(cx);
        self.slash_task = Some(cx.spawn(async move |this, cx| {
            let result = async {
                let commands = async {
                    if skill || !commands_allowed {
                        return Ok(Vec::new());
                    }
                    let value = engine
                        .client()
                        .call(methods::LIST_COMMANDS, params.clone())
                        .await?;
                    serde_json::from_value::<Vec<SlashCommand>>(value)
                        .map_err(|e| RpcError::Failed(e.to_string()))
                };
                let skills = async {
                    let value = engine
                        .client()
                        .call(methods::LIST_SKILLS, params.clone())
                        .await?;
                    serde_json::from_value::<Option<Vec<space_proto::invocation::Skill>>>(value)
                        .map_err(|e| RpcError::Failed(e.to_string()))
                };
                let (commands, skills) = futures::join!(commands, skills);
                merge_invocation_results(commands, skills, skill).map(
                    |(mut rows, supported, warning)| {
                        if !include_skills {
                            rows.retain(|row| row.invocation.prefix() == '/');
                        }
                        (rows, supported, warning)
                    },
                )
            }
            .await;
            this.update(cx, |composer, cx| {
                if composer.slash.request != request || composer.slash.context != context {
                    return;
                }
                composer.slash.loading = false;
                let decoded = result.map(|(candidates, supported, warning)| {
                    composer.slash.supported = supported;
                    composer.slash.error = warning;
                    candidates
                });
                match decoded {
                    Ok(candidates) => {
                        let candidates = if !skill && commands_allowed {
                            with_workspace_commands(
                                candidates,
                                composer.state.read(cx).selected_chat.is_some(),
                            )
                        } else {
                            candidates
                        };
                        composer.slash_cache.insert(context, candidates);
                    }
                    Err(err) => {
                        composer.slash_cache.remove(&context);
                        composer.slash.error = Some(slash_error_message(&err, skill));
                        if !skill && commands_allowed {
                            composer.slash_cache.insert(
                                context,
                                with_workspace_commands(
                                    vec![],
                                    composer.state.read(cx).selected_chat.is_some(),
                                ),
                            );
                        }
                    }
                }
                composer.refilter_slash(cx);
            })
            .ok();
        }));
        cx.notify();
    }

    fn refilter_slash(&mut self, cx: &mut Context<Self>) {
        let query = self
            .slash
            .token
            .as_ref()
            .map(|t| t.query.clone())
            .unwrap_or_default();
        let commands = self
            .slash_cache
            .get(&self.slash.context)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let names: Vec<&str> = commands.iter().map(|c| c.name.as_str()).collect();
        self.slash.filtered = crate::popover::filter_indices(&query, &names);
        self.slash.active = (!self.slash.filtered.is_empty()).then_some(0);

        crate::popover::reset_menu_scroll(&self.slash_scroll, &mut self.popup_bar);
        self.sync_mention_controls(cx);
        cx.notify();
    }

    fn move_slash(&mut self, delta: isize, cx: &mut Context<Self>) {
        self.slash.active =
            crate::popover::menu_step(self.slash.active, self.slash.filtered.len(), delta);
        if let Some(active) = self.slash.active {
            self.slash_scroll.scroll_to_item(active);
        }
        self.sync_mention_controls(cx);
        cx.notify();
    }

    fn dismiss_slash(&mut self, cx: &mut Context<Self>) {
        let dismissed = self.slash.token.as_ref().and_then(|token| {
            self.input
                .read(cx)
                .text()
                .get(token.range.clone())
                .map(|text| (token.range.clone(), text.to_string()))
        });
        self.reset_slash(dismissed, cx);
        cx.notify();
    }

    fn accept_slash(&mut self, cx: &mut Context<Self>) {
        let Some(token) = self.slash.token.clone() else {
            return;
        };
        let Some(command) = self
            .slash
            .active
            .and_then(|active| self.slash.filtered.get(active))
            .and_then(|&ix| {
                self.slash_cache
                    .get(&self.slash.context)
                    .and_then(|c| c.get(ix))
            })
            .cloned()
        else {
            return;
        };
        if let Some(action) = command.workspace_command {
            self.execute_workspace_command(action, token.range, cx);
            return;
        }
        let insertion =
            invocation_insertion(&command.invocation, self.reference_delivery_supported(cx));
        self.input.update(cx, |input, cx| {
            input.replace_plain_token(token.range, &insertion, cx)
        });
        self.reset_slash(None, cx);
        cx.notify();
    }

    fn reset_slash(&mut self, dismissed: Option<(Range<usize>, String)>, cx: &mut Context<Self>) {
        if self.slash.error.is_some() {
            self.slash_cache.remove(&self.slash.context);
        }
        let request = self.slash.request.wrapping_add(1);
        self.slash_task = None;
        self.slash = SlashState {
            request,
            dismissed,
            harness: self.slash.harness,
            catalog_context: self.slash.catalog_context.clone(),
            context: self.slash.context.clone(),
            supported: self.slash.supported,
            ..SlashState::default()
        };
        self.sync_mention_controls(cx);
    }

    fn render_slash_popup(
        &mut self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let theme = &theme.for_popup();

        self.slash.token.as_ref()?;
        let commands = self
            .slash_cache
            .get(&self.slash.context)
            .map(Vec::as_slice)
            .unwrap_or_default();

        let mut card = crate::popover::completion_card(theme)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    window.focus(&this.input.focus_handle(cx), cx);
                }),
            )
            .on_mouse_down_out(cx.listener(|this, _, _, cx| this.dismiss_slash(cx)));
        if let Some(error) = self.slash.error.clone() {
            card = card.child(
                div()
                    .px(px(12.0))
                    .py(px(10.0))
                    .text_size(crate::typography::ui_rems(12.0))
                    .text_color(theme.danger_muted)
                    .child(error),
            );
        }
        if self.slash.loading && commands.is_empty() {
            card = card.child(crate::popover::skeleton_rows(
                "slash-loading",
                theme,
                3,
                cx.entity_id(),
                cx,
            ));
        } else if self.slash.filtered.is_empty() && self.slash.error.is_none() {
            card = card.child(
                div()
                    .px(px(12.0))
                    .py(px(10.0))
                    .text_size(crate::typography::ui_rems(12.0))
                    .text_color(theme.text_muted)
                    .child(if commands.is_empty() {
                        if self.slash.skill {
                            if self.slash.supported {
                                "No skills available for this project"
                            } else {
                                "This agent does not advertise skills"
                            }
                        } else if !crate::settings::current(cx)
                            .skill_completion(self.slash.harness.unwrap_or(HarnessId::Codex))
                            .separate_from_slash
                        {
                            "No commands or skills available"
                        } else {
                            "No slash commands available in this integration"
                        }
                    } else {
                        if self.slash.skill {
                            "No matching skills"
                        } else if !crate::settings::current(cx)
                            .skill_completion(self.slash.harness.unwrap_or(HarnessId::Codex))
                            .separate_from_slash
                        {
                            "No matching commands or skills"
                        } else {
                            "No matching commands"
                        }
                    }),
            );
        } else {
            let mut rows: Vec<gpui::AnyElement> = Vec::with_capacity(self.slash.filtered.len());
            for (row_ix, &cmd_ix) in self.slash.filtered.iter().enumerate() {
                let Some(command) = commands.get(cmd_ix) else {
                    continue;
                };
                let selected = self.slash.active == Some(row_ix);
                let name: SharedString = if command.invocation.prefix() == '$' {
                    skill_display_name(&command.name)
                } else {
                    format!("/{}", command.name)
                }
                .into();
                let mut description = command.description.clone();
                if let Some(hint) = &command.input_hint {
                    if description.is_empty() {
                        description = format!("<{hint}>");
                    } else {
                        description = format!("{description} · <{hint}>");
                    }
                }
                let description: SharedString = description.into();
                rows.push(
                    crate::popover::menu_row(theme, selected, format!("slash-result-{row_ix}"))
                        .id(("slash-result", row_ix))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.slash.active = Some(row_ix);
                            this.accept_slash(cx);
                        }))
                        .child(crate::popover::completion_row_content(
                            theme,
                            crate::icons::icon(if command.invocation.prefix() == '$' {
                                crate::icons::MAGIC_STICK_3
                            } else {
                                crate::icons::COMMAND
                            })
                            .size(px(16.0))
                            .text_color(theme.text_muted)
                            .into_any_element(),
                            name,
                            description,
                        ))
                        .into_any_element(),
                );
            }

            card = card.child(
                crate::popover::menu_scroll_host("slash-scroll-host")
                    .on_hover(cx.listener(Self::on_popup_list_hover))
                    .child(crate::popover::completion_list(
                        "slash-list",
                        &self.slash_scroll,
                        rows,
                    ))
                    .children(crate::popover::rail(self, "slash-scrollbar", theme, cx)),
            );
        }

        Some(crate::popover::full_width_menu_above(
            "slash-popup",
            card.into_any_element(),
            None,
        ))
    }

    fn active_popup_scroll(&self) -> Option<gpui::ScrollHandle> {
        if self.slash.token.is_some() {
            Some(self.slash_scroll.clone())
        } else if self.mention.token.is_some() {
            Some(self.mention_scroll.clone())
        } else {
            None
        }
    }

    fn on_popup_list_hover(
        &mut self,
        hovered: &bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.popup_bar.set_list_hovered(*hovered) {
            cx.notify();
        }
    }

    fn on_state_changed(&mut self, cx: &mut Context<Self>) {
        {
            let state = self.state.read(cx);

            let now = crate::state::clock_now();
            retain_live_interrupts(&mut self.interrupting, |chat_id| {
                matches!(
                    state.indicator_for(chat_id, now),
                    Indicator::Working | Indicator::AwaitingInput
                )
            });
            self.queue_removing
                .retain(|id| state.queue.iter().any(|item| item.id == *id));
        }
        self.interrupt_tasks
            .retain(|chat_id, _| self.interrupting.contains(chat_id));

        let editing_id = self.editing_queued.clone();
        let (key, pending, edited_row_exists) = {
            let s = self.state.read(cx);
            (
                s.selected_chat.clone().unwrap_or_default(),
                pending_input_request(&s.transcript),
                editing_id
                    .as_ref()
                    .is_none_or(|id| s.queue.iter().any(|item| item.id == *id)),
            )
        };

        if key != self.current_key && self.editing_queued.is_some() {
            self.clear_queue_edit(cx);
        } else if !edited_row_exists && self.editing_queued.is_some() && !self.queue_edit_finishing
        {
            self.failure =
                Some("The queued message was removed; your edit remains in the composer".into());

            if let Some((draft, mut attachments, mut appshots)) = self.queue_edit_draft.take() {
                appshots.extend(self.appshots.remove(&self.current_key).unwrap_or_default());
                self.appshots.insert(self.current_key.clone(), appshots);

                let edited = space_proto::attachment_mentions::attachment_mention_prompt(
                    self.input.read(cx).text(),
                );
                let text = [draft, edited]
                    .into_iter()
                    .filter(|text| !text.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n\n");
                self.input.update(cx, |input, cx| input.set_text(text, cx));
                attachments.extend(
                    self.attachments
                        .remove(&self.current_key)
                        .unwrap_or_default()
                        .into_iter()
                        .map(|att| StagedAttachment {
                            mention: None,
                            ..att
                        }),
                );
                self.attachments
                    .insert(self.current_key.clone(), attachments);
            }
            self.clear_queue_edit(cx);
        }

        if key != self.current_key {
            if !key.is_empty() && !self.current_key.is_empty() {
                self.dock_reflow = Default::default();
            }
            let new_thread_launch =
                self.launching_new_chat && self.current_key.is_empty() && !key.is_empty();
            let returning_to_new_thread = !self.current_key.is_empty() && key.is_empty();
            self.launching_new_chat = false;

            if self.wizard.is_none() {
                let old_text = self.input.read(cx).text().to_string();
                if old_text.is_empty() {
                    self.drafts.remove(&self.current_key);
                } else {
                    self.drafts.insert(self.current_key.clone(), old_text);
                }
            }
            let draft = self.drafts.get(&key).cloned().unwrap_or_default();
            self.current_key = key;

            self.wizard = None;

            self.preview = None;
            self.reset_mention(None, cx);
            self.reset_slash(None, cx);

            self.height_morph = None;
            self.last_target_height = 0.0;
            if (new_thread_launch || returning_to_new_thread)
                && !motion::reduced_motion(cx)
                && self.last_rendered_height > 0.0
            {
                self.expanded_mode = returning_to_new_thread;
                let now_ms =
                    self.morph_clock.elapsed().as_secs_f32() * 1000.0 / motion::speed_scale();
                self.flip_morph = Some(FlipMorph::new_thread_transition(
                    self.last_rendered_height,
                    now_ms,
                ));
                self.route_snap_until = None;
            } else {
                self.flip_morph = None;
                self.last_rendered_height = 0.0;
                self.route_snap_until = Some(Instant::now() + Duration::from_millis(ROUTE_SNAP_MS));
            }
            self.input.update(cx, |input, cx| input.set_text(draft, cx));
        }

        if self.editing_queued.is_some() {
            self.on_input_edited(cx);
            cx.notify();
            return;
        }

        match pending {
            Some((request_id, questions)) if !self.answered_requests.contains(&request_id) => {
                let same = self
                    .wizard
                    .as_ref()
                    .is_some_and(|w| w.request_id == request_id);
                if !same {
                    self.input.update(cx, |input, _| input.cancel_dictation());
                    if self.wizard.is_none() {
                        self.drafts.insert(
                            self.current_key.clone(),
                            self.input.read(cx).text().to_string(),
                        );
                    }
                    self.reset_mention(None, cx);
                    let prefill = questions
                        .first()
                        .and_then(|q| q.prefill.clone())
                        .unwrap_or_default();
                    self.wizard = Some(Wizard::new(request_id, questions));
                    self.input
                        .update(cx, |input, cx| input.set_text(prefill, cx));
                    self.advance_task = None;

                    self.input.update(cx, |input, cx| {
                        input.set_placeholder("Type your own answer, or pick an option above", cx)
                    });
                }
            }
            _ => {
                if let Some(wizard) = self.wizard.as_ref() {
                    let transcript = self.state.read(cx).transcript.clone();
                    let released = input_request_resolved(&transcript, &wizard.request_id)
                        || (!transcript.is_empty()
                            && !self.answered_requests.contains(&wizard.request_id));
                    if released {
                        self.wizard = None;
                        self.advance_task = None;
                        let draft = self
                            .drafts
                            .get(&self.current_key)
                            .cloned()
                            .unwrap_or_default();
                        self.input.update(cx, |input, cx| {
                            input.set_text(draft, cx);
                            input.set_placeholder("Do anything…", cx);
                        });
                    }
                }
            }
        }
        let input_context = message_input_context(self.wizard.is_some());
        self.input
            .update(cx, |input, cx| input.set_key_context(input_context, cx));
        self.on_input_edited(cx);
        cx.notify();
    }

    pub(crate) fn run_live(&self, cx: &App) -> bool {
        let s = self.state.read(cx);
        let Some(chat_id) = s.selected_chat.as_deref() else {
            return false;
        };
        matches!(
            s.indicator_for(chat_id, chrono::Utc::now()),
            Indicator::Working | Indicator::AwaitingInput
        )
    }

    fn reference_delivery_supported(&self, cx: &App) -> bool {
        self.state.read(cx).engine().is_some_and(|engine| {
            engine
                .engine_info()
                .supports(capabilities::COMPOSER_REFERENCES_V1)
        })
    }

    pub(crate) fn check_reference_delivery(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        if references_require_update(text, self.reference_delivery_supported(cx)) {
            self.failure = Some(
                "Update Space to send file, command, or skill references. Your draft is preserved."
                    .into(),
            );
            self.failure_key = Some(self.current_key.clone());
            cx.notify();
            return false;
        }
        true
    }

    fn send_blocked(&self, cx: &App) -> bool {
        if self.queue_edit_finishing {
            return true;
        }
        let state = self.state.read(cx);
        if state.review_comment_flush_pending(&self.current_key) {
            return true;
        }
        if state.selected_chat.is_some() {
            return false;
        }

        self.pickers.read(cx).no_agents_available()
    }

    fn button_mode(&self, cx: &App) -> SendButtonMode {
        if self.editing_queued.is_some() {
            return SendButtonMode::Send;
        }
        let has_text = self.input.read(cx).dictation.phase.active()
            || composer_has_content(
                self.input.read(cx).text(),
                self.staged().len() + self.staged_appshots().len(),
                self.staged_comments(cx).len(),
            );
        send_button_mode(self.run_live(cx), has_text)
    }

    fn execute_workspace_command(
        &mut self,
        command: WorkspaceCommand,
        range: Range<usize>,
        cx: &mut Context<Self>,
    ) {
        self.input
            .update(cx, |input, cx| input.remove_completion_token(range, cx));
        self.reset_slash(None, cx);
        self.failure = None;
        self.failure_key = None;
        cx.emit(ComposerEvent::WorkspaceCommand(command));
        cx.notify();
    }

    fn on_submit(&mut self, cx: &mut Context<Self>) {
        if self
            .input
            .update(cx, |input, cx| input.finish_dictation(true, cx))
        {
            return;
        }
        if self.commit_queue_edit(cx) {
            return;
        }
        if self.wizard.is_some() {
            let typed = self.input.read(cx).text().to_string();
            if let Some(w) = self.wizard.as_mut() {
                w.set_typed(typed);
            }
            self.wizard_advance(cx);
            return;
        }

        let text = self.input.read(cx).text().to_string();
        if let Some(action) = self
            .slash_cache
            .get(&self.slash.context)
            .and_then(|rows| workspace_command_for_text(self.input.read(cx).text(), rows))
        {
            self.execute_workspace_command(action, 0..self.input.read(cx).text().len(), cx);
            return;
        }
        let no_content = !composer_has_content(
            &text,
            self.staged().len() + self.staged_appshots().len(),
            self.staged_comments(cx).len(),
        );
        match self.button_mode(cx) {
            SendButtonMode::Stop => {}
            _ if no_content => {}
            _ if self.send_blocked(cx) => {}
            SendButtonMode::Send => self.send(text, false, cx),

            SendButtonMode::Queue => self.send(text, true, cx),
        }
    }

    fn on_modified_submit(&mut self, cx: &mut Context<Self>) {
        if self
            .input
            .update(cx, |input, cx| input.finish_dictation(true, cx))
        {
            return;
        }
        if self.commit_queue_edit(cx) {
            return;
        }
        let has_content = composer_has_content(
            self.input.read(cx).text(),
            self.staged().len() + self.staged_appshots().len(),
            self.staged_comments(cx).len(),
        );
        match modified_submit_target(has_content) {
            ModifiedSubmitTarget::SubmitContent => self.on_submit(cx),
            ModifiedSubmitTarget::ActivateLatestQueued => self.activate_latest_queued(cx),
        }
    }

    fn send(&mut self, text: String, queue: bool, cx: &mut Context<Self>) {
        if !self.check_reference_delivery(&text, cx) {
            return;
        }
        let Some(engine) = self.state.read(cx).engine().cloned() else {
            self.failure = Some("Engine not connected".into());
            self.failure_key = None;
            cx.notify();
            return;
        };

        let (chat_id, is_new) = match self.state.read(cx).selected_chat.clone() {
            Some(id) => (id, false),
            None => (uuid::Uuid::new_v4().to_string(), true),
        };

        let plan = self.pickers.read(cx).session_checkout_plan(cx);

        let resolved = self.pickers.read(cx).resolved(cx);
        let existing_cwd = self
            .state
            .read(cx)
            .selected_chat_row()
            .and_then(|c| c.cwd.clone());

        let space = self.state.read(cx).selected_space_row().cloned();
        let local_device_id = self.state.read(cx).local_device_id.clone();
        let target_device_id = self.state.read(cx).effective_device_id();
        let device_id = if is_new {
            target_device_id
                .clone()
                .unwrap_or_else(|| "local".to_string())
        } else {
            self.state
                .read(cx)
                .selected_chat_row()
                .map(|c| c.device_id.clone())
                .or_else(|| local_device_id.clone())
                .unwrap_or_else(|| "local".to_string())
        };

        let host_device_id: Option<String> = None;
        let space_id = space.as_ref().map(|s| s.id.clone());
        let space_path = space.as_ref().map(|s| s.path.clone());

        let scratch_folders = {
            let state = self.state.read(cx);
            let host = if device_id == "local" {
                local_device_id.as_deref()
            } else {
                Some(device_id.as_str())
            };
            host.is_some_and(|host| {
                state.device_supports(host, space_proto::capabilities::PROJECTLESS_SCRATCH_V1)
            })
        };
        let create_side_chat = self.state.update(cx, |state, _| {
            if state.side_chat_unsaved()
                && let Some(mut config) = resolved.chat_config()
            {
                if let Some(existing) = state.selected_chat_row().and_then(|c| c.config.as_ref()) {
                    config.sandbox = existing.sandbox;
                }
                state.apply_chat_config(&chat_id, config);
            }
            state.unsaved_side_chat_create(&chat_id)
        });
        if queue && !is_new {
            let capability = if self.staged().is_empty() && self.staged_appshots().is_empty() {
                capabilities::MESSAGE_QUEUE_V1
            } else {
                capabilities::MESSAGE_QUEUE_ATTACHMENTS_V1
            };
            if !engine.engine_info().supports(capability)
                || !self.state.read(cx).chat_host_supports(&chat_id, capability)
            {
                self.failure =
                    Some("Update the chat's engine to queue messages during a response.".into());
                cx.notify();
                return;
            }
        }

        let ordinary_staged = self
            .attachments
            .remove(&self.current_key)
            .unwrap_or_default();
        self.attachment_drafts.remove(&self.current_key);
        let staged_appshots = self.appshots.remove(&self.current_key).unwrap_or_default();
        let mut staged = ordinary_staged.clone();
        staged.extend(
            staged_appshots
                .iter()
                .map(|appshot| appshot.screenshot.clone()),
        );

        let key = self.current_key.clone();
        let comments = self.state.update(cx, |state, cx| {
            let taken = state.take_review_comments(&key);
            if !taken.is_empty() {
                cx.notify();
            }
            taken
        });
        let typed = text.clone();

        let attached: Vec<u32> = ordinary_staged
            .iter()
            .filter_map(|att| att.mention)
            .collect();
        let text = space_proto::attachment_mentions::demote_unattached_mentions(&text, &attached);
        let text = crate::comments::with_comments(&text, &comments);
        self.preview = None;
        let message_id = uuid::Uuid::new_v4().to_string();
        let created_at = chrono::Utc::now().timestamp_millis();

        let queue = queue && !is_new;
        let clean_queue_attachment_text = staged.is_empty()
            || (engine
                .engine_info()
                .supports(capabilities::MESSAGE_QUEUE_CLEAN_ATTACHMENT_TEXT_V1)
                && self.state.read(cx).chat_host_supports(
                    &chat_id,
                    capabilities::MESSAGE_QUEUE_CLEAN_ATTACHMENT_TEXT_V1,
                ));

        let queued_flow = !queue
            && staged_appshots.is_empty()
            && !staged.is_empty()
            && self.state.read(cx).engine().is_some_and(|engine| {
                engine
                    .engine_info()
                    .supports(capabilities::MESSAGE_QUEUE_ATTACHMENTS_V1)
            });

        let upload_ids: Vec<String> = staged
            .iter()
            .map(|_| uuid::Uuid::new_v4().to_string())
            .collect();

        let echo_paths: Vec<String> = if queued_flow {
            staged
                .iter()
                .zip(&upload_ids)
                .map(|(att, id)| format!("pending://{id}/{}", att.name))
                .collect()
        } else {
            staged
                .iter()
                .map(|att| format!("pending/{}/{}", att.id, att.name))
                .collect()
        };
        let echo_appshot_paths: HashMap<String, String> = staged
            .iter()
            .zip(&echo_paths)
            .map(|(attachment, path)| (attachment.id.clone(), path.clone()))
            .collect();
        let echo_text = attachments::with_attachments(
            &appshots::with_appshots(&text, &staged_appshots, &echo_appshot_paths),
            &echo_paths,
        );

        if queued_flow {
            for (upload_id, att) in upload_ids.iter().zip(&staged) {
                attachments::seed_staged_alias(&device_id, upload_id, att);
                if let Some(local) = local_device_id.as_deref()
                    && local != device_id
                {
                    attachments::seed_staged_alias(local, upload_id, att);
                }
            }
        }
        for (path, att) in echo_paths.iter().zip(&staged) {
            attachments::seed_staged(&device_id, path, att);
            if let Some(local) = local_device_id.as_deref()
                && local != device_id
            {
                attachments::seed_staged(local, path, att);
            }
        }

        let echo = SessionMessageEntry {
            id: message_id.clone(),
            role: space_doc::MessageRole::User,
            parts: vec![MessagePart::Text {
                id: "t0".into(),
                text: echo_text.clone(),
            }],
            created_at,
            device_id: "local".into(),
            status: None,
            continuation_of: None,
            duration_ms: None,
        };
        self.launching_new_chat = is_new;
        if is_new {
            cx.emit(ComposerEvent::NewThreadTransitionStarted);
        }

        let creates_chat = is_new || create_side_chat.is_some();
        if is_new {
            self.state.update(cx, |s, cx| {
                s.select_chat(Some(chat_id.clone()), cx);
            });
        }
        if should_publish_optimistic_echo(queue) {
            self.state.update(cx, |s, cx| {
                s.push_echo(&chat_id, echo);

                if creates_chat {
                    s.begin_first_send(&chat_id, &message_id, chrono::Utc::now());
                } else {
                    s.begin_pending_send(&chat_id, &message_id, chrono::Utc::now());
                }
                cx.notify();
            });
        }
        self.input.update(cx, |input, cx| input.set_text("", cx));
        self.drafts.remove(&self.current_key);
        self.failure = None;
        self.sending = true;

        if should_publish_optimistic_echo(queue) {
            cx.emit(ComposerEvent::Sent {
                chat_id: chat_id.clone(),
                message_id: message_id.clone(),
            });
        }
        cx.notify();

        let restore_text = typed;
        let err_chat_id = chat_id.clone();
        let err_message_id = message_id.clone();
        self.send_task = Some(cx.spawn(async move |this, cx| {
            let result: Result<Option<String>, String> = async {

                let mut content = text.clone();
                let mut attachment_paths: Vec<String> = Vec::new();
                let mut transfers: Vec<serde_json::Value> = Vec::new();
                if !staged.is_empty() && queued_flow {

                    let progress = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
                    let total: u64 = staged.iter().map(|a| a.bytes().len() as u64).sum();
                    {
                        let progress = progress.clone();
                        this.update(cx, |composer, cx| {
                            composer.state.update(cx, |s, cx| {
                                s.begin_upload_progress(total, progress);
                                cx.notify();
                            });
                        })
                        .ok();
                    }
                    for (att, upload_id) in staged.iter().zip(&upload_ids) {
                        if let Err(err) = attachments::upload_attachment(
                            &engine,
                            cx.background_executor(),
                            upload_id,
                            att,
                            Some(progress.clone()),
                        )
                        .await
                        {
                            tracing::warn!(name = %att.name, error = %err, "local attachment stage failed");
                            return Err("Couldn't stage the attachment locally.".to_string());
                        }
                        transfers.push(serde_json::json!({
                            "uploadId": upload_id,
                            "fileName": att.name,
                        }));
                    }

                    attachment_paths = echo_paths.clone();
                    content = echo_text.clone();
                } else if !staged.is_empty() {
                    let progress = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
                    let total: u64 = staged.iter().map(|a| a.bytes().len() as u64).sum();
                    {
                        let progress = progress.clone();
                        this.update(cx, |composer, cx| {
                            composer.state.update(cx, |s, cx| {
                                s.begin_upload_progress(total, progress);
                                cx.notify();
                            });
                        })
                        .ok();
                    }
                    for (att, upload_id) in staged.iter().zip(&upload_ids) {
                        match attachments::upload_attachment(
                            &engine,
                            cx.background_executor(),
                            upload_id,
                            att,
                            Some(progress.clone()),
                        )
                        .await
                        {
                            Ok(path) => attachment_paths.push(path),
                            Err(err) => {
                                tracing::warn!(name = %att.name, error = %err, "attachment upload failed");
                                return Err(
                                    "Couldn't upload the attachment — the device may be offline."
                                        .to_string(),
                                );
                            }
                        }
                    }

                    let seed_device = host_device_id.clone().unwrap_or_else(|| device_id.clone());
                    for (path, att) in attachment_paths.iter().zip(&staged) {
                        attachments::seed_staged(&seed_device, path, att);
                        if seed_device != device_id {
                            attachments::seed_staged(&device_id, path, att);
                        }
                    }
                    let appshot_paths: HashMap<String, String> = staged
                        .iter()
                        .zip(&attachment_paths)
                        .map(|(attachment, path)| (attachment.id.clone(), path.clone()))
                        .collect();
                    content = attachments::with_attachments(
                        &appshots::with_appshots(&text, &staged_appshots, &appshot_paths),
                        &attachment_paths,
                    );

                    if should_publish_optimistic_echo(queue) {
                        let refreshed = SessionMessageEntry {
                            id: message_id.clone(),
                            role: space_doc::MessageRole::User,
                            parts: vec![MessagePart::Text {
                                id: "t0".into(),
                                text: content.clone(),
                            }],
                            created_at,
                            device_id: "local".into(),
                            status: None,
                            continuation_of: None,
                            duration_ms: None,
                        };
                        let echo_chat_id = chat_id.clone();
                        this.update(cx, |composer, cx| {
                            composer.state.update(cx, |s, cx| {
                                s.remove_echo(&echo_chat_id, &message_id);
                                s.push_echo(&echo_chat_id, refreshed);
                                cx.notify();
                            });
                        })
                        .ok();
                    }
                }

                let mut cwd = if is_new {

                    space_path.clone().or_else(|| {
                        Some(if scratch_folders {
                            space_proto::projectless::scratch_cwd(&chat_id, chrono::Utc::now())
                        } else {
                            "~".to_string()
                        })
                    })
                } else {
                    existing_cwd
                }
                .unwrap_or_else(|| ".".to_string());
                let mut worktree_cwd: Option<String> = None;

                let mut run_worktree: Option<space_proto::WorktreeSpec> = None;

                let mut chat_branch: Option<String> = None;
                if is_new && space_path.is_some() {
                    match &plan {
                        crate::pickers::CheckoutPlan::CurrentCheckout { branch } => {
                            chat_branch = branch.clone();
                        }
                        crate::pickers::CheckoutPlan::ReuseWorktree { path, branch } => {
                            cwd = path.clone();
                            worktree_cwd = Some(path.clone());
                            chat_branch = Some(branch.clone());
                        }
                        crate::pickers::CheckoutPlan::NewWorktree { base } => {

                            chat_branch = base.clone();
                            if let Some(repo_path) = &space_path {

                                let base =
                                    base.clone().unwrap_or_else(|| "HEAD".to_string());
                                run_worktree = Some(space_proto::WorktreeSpec {
                                    repo_path: repo_path.clone(),
                                    base,
                                    space_id: space_id.clone(),
                                });
                            }
                        }
                    }
                }

                if is_new {
                    let mut mutate = serde_json::json!({
                        "op": "createChat",
                        "chatId": chat_id,
                    });
                    if let Some(object) = mutate.as_object_mut() {
                        match &space_id {
                            Some(space_id) => {
                                object.insert(
                                    "spaceId".into(),
                                    serde_json::Value::String(space_id.clone()),
                                );
                            }
                            None => {
                                object.insert(
                                    "deviceId".into(),
                                    serde_json::Value::String(device_id.clone()),
                                );

                                object.insert("cwd".into(), serde_json::Value::String(cwd.clone()));
                            }
                        }
                    }
                    if let Some(object) = mutate.as_object_mut() {
                        if let Some(worktree_cwd) = &worktree_cwd {
                            object.insert(
                                "cwd".into(),
                                serde_json::Value::String(worktree_cwd.clone()),
                            );
                        }
                        if let Some(branch) = &chat_branch {
                            object.insert(
                                "branch".into(),
                                serde_json::Value::String(branch.clone()),
                            );
                        }
                        if let Some(config) = resolved.chat_config()
                            && let Ok(config) = serde_json::to_value(&config)
                        {
                            object.insert("config".into(), config);
                        }
                    }
                    match attachments::call_with_timeout(
                        &engine,
                        cx.background_executor(),
                        methods::MUTATE,
                        mutate,
                        std::time::Duration::from_secs(30),
                    )
                    .await
                    {
                        Ok(_) => {}
                        Err(err) => {
                            tracing::warn!(error = %err, "CreateChat mutate unavailable; doc host will materialize the chat");
                        }
                    }
                }

                if let Some(create) = create_side_chat {
                    if let Err(err) = attachments::call_with_timeout(
                        &engine,
                        cx.background_executor(),
                        methods::MUTATE,
                        create,
                        std::time::Duration::from_secs(30),
                    )
                    .await
                    {
                        tracing::warn!(error = %err, "side chat createChat failed");
                        return Err("Couldn't create the side chat.".to_string());
                    }
                    let saved = chat_id.clone();
                    this.update(cx, |composer, cx| {
                        composer
                            .state
                            .update(cx, |s, cx| s.side_chat_saved(&saved, cx));
                    })
                    .ok();
                }

                if queue {

                    let appshot_paths = staged.iter().zip(&attachment_paths)
                        .map(|(attachment, path)| (attachment.id.clone(), path.clone())).collect();
                    let queue_body = appshots::with_appshots(&text, &staged_appshots, &appshot_paths);
                    let queue_text = if !clean_queue_attachment_text {
                        content.as_str()
                    } else if queue_body.trim().is_empty() && !attachment_paths.is_empty() {
                        attachments::attachment_only_text(&attachment_paths)
                    } else {
                        queue_body.as_str()
                    };
                    let params = serde_json::json!({
                        "chatId": chat_id,
                        "text": queue_text,
                        "attachments": attachment_paths,
                        "holdForTurnEnd": true,
                    });
                    let reply = engine
                        .client()
                        .call(methods::QUEUE_MESSAGE, params)
                        .await
                        .map_err(|e| format!("Send failed: {e}"))?;
                    let queue_id = reply
                        .get("id")
                        .and_then(serde_json::Value::as_str)
                        .filter(|id| !id.is_empty())
                        .ok_or_else(|| "Send failed: queue did not return an id".to_string())?;
                    return Ok(Some(queue_id.to_string()));
                }

                let expects_setup_handoff = run_worktree
                    .as_ref()
                    .and_then(|spec| spec.space_id.as_ref())
                    .is_some();
                let command = SessionCommandPayload::Run {
                    request: RunRequest {
                        mcp: None,
                        prompt: content.clone(),
                        harness: resolved.harness,
                        model: resolved.model.clone(),
                        reasoning: resolved.reasoning,
                        model_options: resolved.model_options.clone(),
                        cwd,
                        sandbox: SandboxLevel::WorkspaceWrite,
                        auto_approve: false,
                        access: resolved.access,
                        plan: resolved.plan,
                        resume: None,
                        attachments: attachment_paths,
                        worktree: run_worktree,
                        env: Default::default(),
                    },
                    message_id: message_id.clone(),
                };
                let command = serde_json::to_value(&command)
                    .map_err(|e| format!("Send failed: {e}"))?;
                let mut params = serde_json::json!({ "chatId": chat_id, "command": command });
                if !transfers.is_empty() {
                    params["transfers"] = serde_json::Value::Array(transfers);
                }

                let queued = attachments::call_with_timeout(
                    &engine,
                    cx.background_executor(),
                    methods::QUEUE_COMMAND,
                    params,
                    std::time::Duration::from_secs(30),
                )
                .await
                .map_err(|e| format!("Send failed: {e}"))?;
                if expects_setup_handoff
                    && let Some(command_id) = queued
                        .get("commandId")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string)
                {
                    let poll_engine = engine.clone();
                    let poll_chat_id = chat_id.clone();
                    this.update(cx, |_, cx| {
                        cx.spawn(async move |this, cx| {
                            for _ in 0..480 {
                                let mut params = serde_json::json!({
                                    "chatId": poll_chat_id,
                                    "commandId": command_id,
                                });

                                match attachments::call_with_timeout(
                                    &poll_engine,
                                    cx.background_executor(),
                                    methods::TAKE_PROJECT_ACTION_SETUP,
                                    params,
                                    std::time::Duration::from_secs(10),
                                )
                                .await
                                {
                                    Ok(value) if value.get("ready").and_then(|v| v.as_bool()) == Some(true) => {
                                        let setup_action = value
                                            .get("setupAction")
                                            .cloned()
                                            .filter(|value| !value.is_null())
                                            .and_then(|value| serde_json::from_value(value).ok());
                                        let setup_error = value
                                            .get("setupError")
                                            .and_then(|value| value.as_str())
                                            .map(str::to_string);
                                        this.update(cx, |_, cx| {
                                        cx.emit(ComposerEvent::WorktreeSetup {
                                            chat_id: poll_chat_id.clone(),
                                            setup_action,
                                            setup_error,
                                        });
                                        })
                                        .ok();
                                        return;
                                    }
                                    Err(error) if error.starts_with("unknown method: ") => return,
                                    Ok(_) | Err(_) => {}
                                }
                                cx.background_executor()
                                    .timer(Duration::from_millis(250))
                                    .await;
                            }
                            tracing::warn!(
                                chat = %poll_chat_id,
                                command = %command_id,
                                "worktree setup handoff timed out"
                            );
                        })
                        .detach();
                    })
                    .ok();
                }
                Ok(None)
            }
            .await;
            if result.is_err() && is_new {

                let _ = attachments::call_with_timeout(
                    &engine,
                    cx.background_executor(),
                    methods::MUTATE,
                    serde_json::json!({ "op": "deleteChat", "chatId": err_chat_id }),
                    std::time::Duration::from_secs(5),
                )
                .await;
            }
            this.update(cx, |composer, cx| {
                composer.sending = false;
                composer
                    .state
                    .update(cx, |s, _| s.end_upload_progress());
                if let Ok(Some(message_id)) = &result {
                    cx.emit(ComposerEvent::Queued {
                        chat_id: err_chat_id.clone(),
                        message_id: message_id.clone(),
                    });
                }
                if let Err(message) = result {

                    let restore_key = if is_new {
                        String::new()
                    } else {
                        err_chat_id.clone()
                    };
                    composer.failure = Some(message.into());
                    composer.failure_key = Some(restore_key.clone());
                    composer.state.update(cx, |s, cx| {
                        s.remove_echo(&err_chat_id, &err_message_id);
                        s.end_pending_send(&err_chat_id, &err_message_id);
                        if is_new && s.selected_chat.as_deref() == Some(err_chat_id.as_str()) {

                            s.select_chat(None, cx);
                        }
                        for comment in &comments {
                            s.add_review_comment(&restore_key, comment.clone());
                        }
                        cx.notify();
                    });
                    if is_new && composer.current_key != restore_key {

                        composer.drafts.insert(restore_key.clone(), restore_text.clone());
                    } else {

                        composer.input.update(cx, |input, cx| input.set_text(restore_text, cx));
                    }
                    if !ordinary_staged.is_empty() {

                        let mut merged = ordinary_staged.clone();
                        for key in [err_chat_id.clone(), restore_key.clone()] {
                            if let Some(slot) = composer.attachments.get_mut(&key) {
                                let fresh: Vec<_> = slot
                                    .drain(..)
                                    .filter(|e| !merged.iter().any(|f| f.id == e.id))
                                    .collect();
                                merged.extend(fresh);
                            }
                        }
                        composer.attachments.insert(restore_key.clone(), merged);
                    }
                    composer.restore_failed_appshots(&staged_appshots, &err_chat_id, &restore_key);
                }
                cx.notify();
            })
            .ok();
        }));
    }

    pub(crate) fn interrupt_selected(&mut self, cx: &mut Context<Self>) {
        let Some(chat_id) = self.state.read(cx).selected_chat.clone() else {
            return;
        };
        self.interrupt_chat(chat_id, cx);
    }

    pub(crate) fn interrupt_chat(&mut self, chat_id: String, cx: &mut Context<Self>) {
        let Some(engine) = self.state.read(cx).engine().cloned() else {
            return;
        };
        if !begin_interrupt(&mut self.interrupting, &chat_id) {
            return;
        }
        let params = interrupt_params(&chat_id);
        let task_chat_id = chat_id.clone();
        let failure_chat = chat_id.clone();
        let task = cx.spawn(async move |this, cx| {
            let result = engine.client().call(methods::QUEUE_COMMAND, params).await;
            if let Err(err) = result {
                this.update(cx, |composer, cx| {
                    composer.interrupting.remove(&task_chat_id);
                    composer.failure = Some(format!("Stop failed: {err}").into());
                    composer.failure_key = Some(failure_chat);
                    cx.notify();
                })
                .ok();
            }
        });
        self.interrupt_tasks.insert(chat_id, task);
    }

    pub(crate) fn is_interrupting(&self, chat_id: &str) -> bool {
        self.interrupting.contains(chat_id)
    }

    fn wizard_select(&mut self, option_ix: usize, cx: &mut Context<Self>) {
        let Some(wizard) = self.wizard.as_mut() else {
            return;
        };
        let step = wizard.select(option_ix);
        let has_pick = wizard.page_has_pick();
        self.input.update(cx, |input, cx| {
            input.set_placeholder(
                if has_pick {
                    "Type your own answer, or leave this blank to use the selected option"
                } else {
                    "Type your own answer, or pick an option above"
                },
                cx,
            )
        });
        match step {
            WizardStep::AutoAdvance => self.schedule_auto_advance(cx),
            WizardStep::Done(answers) => self.wizard_finish(answers, cx),
            WizardStep::Stay => {}
        }
        cx.notify();
    }

    fn schedule_auto_advance(&mut self, cx: &mut Context<Self>) {
        self.advance_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(AUTO_ADVANCE_MS))
                .await;
            this.update(cx, |composer, cx| composer.wizard_advance(cx))
                .ok();
        }));
    }

    fn wizard_advance(&mut self, cx: &mut Context<Self>) {
        let text = self.input.read(cx).text().to_string();
        let Some(wizard) = self.wizard.as_mut() else {
            return;
        };
        wizard.set_typed(text);
        match wizard.advance() {
            WizardStep::Done(answers) => self.wizard_finish(answers, cx),
            _ => {
                let text = wizard.typed.get(wizard.page).cloned().unwrap_or_default();
                self.input.update(cx, |input, cx| input.set_text(text, cx));
                cx.notify();
            }
        }
    }

    fn wizard_back(&mut self, cx: &mut Context<Self>) {
        let text = self.input.read(cx).text().to_string();
        if let Some(wizard) = self.wizard.as_mut() {
            wizard.set_typed(text);
            wizard.back();
            let text = wizard.typed.get(wizard.page).cloned().unwrap_or_default();
            self.input.update(cx, |input, cx| input.set_text(text, cx));
            cx.notify();
        }
    }

    fn wizard_dismiss(&mut self, cx: &mut Context<Self>) {
        self.wizard_finish(Vec::new(), cx);
    }

    fn wizard_finish(&mut self, answers: Vec<UserInputAnswer>, cx: &mut Context<Self>) {
        let Some(wizard) = self.wizard.take() else {
            return;
        };
        self.advance_task = None;
        self.answered_requests.insert(wizard.request_id.clone());
        let draft = self
            .drafts
            .get(&self.current_key)
            .cloned()
            .unwrap_or_default();
        self.input.update(cx, |input, cx| {
            input.set_text(draft, cx);

            input.set_placeholder("Do anything…", cx);
            input.set_key_context(MESSAGE_COMPOSER_CONTEXT, cx);
        });
        let Some(engine) = self.state.read(cx).engine().cloned() else {
            return;
        };
        let Some(chat_id) = self.state.read(cx).selected_chat.clone() else {
            return;
        };
        let request_id = wizard.request_id.clone();
        let failed = if answers.is_empty() {
            "Closing the question failed"
        } else {
            "Answer failed"
        };
        let command = SessionCommandPayload::RespondInput {
            request_id: request_id.clone(),
            answers,
        };
        let failure_chat = chat_id.clone();
        let params = match serde_json::to_value(&command) {
            Ok(value) => serde_json::json!({ "chatId": chat_id, "command": value }),
            Err(_) => return,
        };

        self.action_task = Some(cx.spawn(async move |this, cx| {
            let result = engine.client().call(methods::QUEUE_COMMAND, params).await;
            if let Err(err) = result {
                this.update(cx, |composer, cx| {
                    composer.failure = Some(format!("{failed}: {err}").into());
                    composer.failure_key = Some(failure_chat);

                    composer.answered_requests.remove(&request_id);
                    cx.notify();
                })
                .ok();
                return;
            }

            cx.background_executor().timer(Duration::from_secs(2)).await;
            this.update(cx, |composer, cx| {
                let transcript = composer.state.read(cx).transcript.clone();
                let still_pending = pending_input_request(&transcript)
                    .is_some_and(|(pending_id, _)| pending_id == request_id);
                if still_pending && composer.answered_requests.remove(&request_id) {
                    cx.notify();
                }
            })
            .ok();
        }));
        cx.notify();
    }

    fn on_wizard_key(&mut self, event: &KeyDownEvent, window: &Window, cx: &mut Context<Self>) {
        let input_focused = self.input.read(cx).focus_handle.is_focused(window);
        let input_empty = self.input.read(cx).is_empty();
        let key = event.keystroke.key.as_str();

        if let Ok(digit) = key.parse::<usize>()
            && (1..=9).contains(&digit)
            && !event.keystroke.modifiers.modified()
        {
            if !input_focused || input_empty {
                self.wizard_select(digit - 1, cx);

                cx.stop_propagation();
            }
        } else if key == "enter" {
            if !input_focused {
                self.wizard_advance(cx);
                cx.stop_propagation();
            }
        } else if key == "escape" {
            if wizard_escape_goes_back(key, input_focused, input_empty) {
                let dismisses = self.wizard.as_ref().is_some_and(|wizard| {
                    wizard_escape_dismisses(wizard.page, wizard.page_has_pick(), input_empty)
                });
                if dismisses {
                    self.wizard_dismiss(cx);
                } else {
                    self.wizard_back(cx);
                }
            }
            cx.stop_propagation();
        }
    }

    fn render_wizard(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = Theme::of(cx).clone();
        let Some(wizard) = self.wizard.clone() else {
            return gpui::Empty.into_any_element();
        };
        let counter = wizard.counter();
        let Some(question) = wizard.current().cloned() else {
            return gpui::Empty.into_any_element();
        };

        let answer_cap = TEXTAREA_MAX - TEXTAREA_PAD_V;
        self.input.update(cx, |input, cx| {
            if input.viewport_height != Some(answer_cap)
                || input.settled_viewport_height != Some(answer_cap)
                || input.resizing
                || input.overflow_top_padding != 0.0
            {
                input.viewport_height = Some(answer_cap);
                input.settled_viewport_height = Some(answer_cap);
                input.resizing = false;
                input.overflow_top_padding = 0.0;
                cx.notify();
            }
        });
        let page = wizard.page;
        let last = page + 1 >= wizard.questions.len();
        let typed_empty = self.input.read(cx).is_empty();
        let can_advance = wizard.page_has_pick() || !typed_empty || question.multiline;

        let escape_closes = wizard_escape_dismisses(page, wizard.page_has_pick(), typed_empty);
        let dismiss_hover_key: SharedString = format!("wizard-dismiss-{}", cx.entity_id()).into();

        let options = question.options.iter().enumerate().map(|(ix, label)| {
            let picked = wizard.is_picked(ix) && typed_empty;
            div()
                .id(("wizard-option", ix))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(12.0))
                .px(px(14.0))
                .py(px(10.0))
                .rounded(px(12.0))
                .border_1()
                .border_color(if picked {
                    crate::theme::ink(0.16)
                } else {
                    gpui::transparent_black()
                })
                .bg(if picked {
                    crate::theme::ink(0.09)
                } else {
                    motion::hover_blend(
                        &format!("wizard-option-{ix}"),
                        crate::theme::ink(0.025),
                        crate::theme::ink(0.06),
                    )
                })
                .on_hover(motion::hover_listener(format!("wizard-option-{ix}")))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| this.wizard_select(ix, cx)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(crate::typography::ui_rems(13.5))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(if picked {
                            theme.text
                        } else {
                            theme.text.opacity(0.9)
                        })
                        .child(SharedString::from(label.clone())),
                )
                .when(ix < 9, |el| {
                    el.child(
                        div()
                            .flex_none()
                            .size(px(22.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(6.0))
                            .bg(if picked {
                                crate::theme::ink(0.16)
                            } else {
                                crate::theme::ink(0.05)
                            })
                            .text_size(crate::typography::ui_rems(11.0))
                            .text_color(if picked {
                                theme.text
                            } else {
                                theme.text_muted.opacity(0.6)
                            })
                            .child(SharedString::from(format!("{}", ix + 1))),
                    )
                })
        });

        let panel = div()
            .id("question-panel")
            .track_focus(&self.wizard_focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                this.on_wizard_key(event, window, cx)
            }))
            .occlude()
            .relative()
            .rounded(px(COMPOSER_RADIUS))
            .border_1()
            .border_color(theme.border)
            .bg(theme.composer_surface_bg())
            .when(!theme.is_frost(), |el| el.shadow_lg())
            .flex()
            .flex_col()
            .child(
                div()
                    .px(px(16.0))
                    .pt(px(16.0))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(10.0))
                            .pr(px(32.0))
                            .child(
                                div()
                                    .text_size(crate::typography::ui_rems(10.5))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(theme.text_muted.opacity(0.6))
                                    .child(SharedString::from(crate::popover::tracked_upper(
                                        &question.header,
                                    ))),
                            )
                            .when(wizard.questions.len() > 1, |el| {
                                el.child(
                                    div()
                                        .h(px(20.0))
                                        .px(px(6.0))
                                        .flex()
                                        .items_center()
                                        .rounded(px(6.0))
                                        .bg(crate::theme::ink(0.06))
                                        .text_size(crate::typography::ui_rems(10.0))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(theme.text_muted.opacity(0.6))
                                        .child(SharedString::from(counter)),
                                )
                            }),
                    )
                    .child(
                        div()
                            .mt(px(6.0))
                            .pr(px(32.0))
                            .text_size(crate::typography::ui_rems(15.0))
                            .line_height(px(20.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.text)
                            .child(SharedString::from(question.question.clone())),
                    )
                    .when(question.multi_select, |el| {
                        el.child(
                            div()
                                .mt(px(4.0))
                                .text_size(crate::typography::ui_rems(12.0))
                                .text_color(theme.text_muted.opacity(0.65))
                                .child(SharedString::from("Select one or more options.")),
                        )
                    })
                    .child(
                        div()
                            .mt(px(12.0))
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .children(options),
                    )
                    .child(
                        div()
                            .mt(px(12.0))
                            .border_t_1()
                            .border_color(crate::theme::hairline(0.06))
                            .pt(px(12.0))
                            .pb(px(4.0))
                            .px(px(4.0))
                            .child(self.input.clone()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_between()
                    .items_center()
                    .px(px(16.0))
                    .pb(px(16.0))
                    .pt(px(4.0))
                    .child(if page > 0 {
                        crate::popover::btn_ghost(&theme, "Back", "wizard-back")
                            .id("wizard-back")
                            .on_click(cx.listener(|this, _, _, cx| this.wizard_back(cx)))
                            .into_any_element()
                    } else {
                        gpui::Empty.into_any_element()
                    })
                    .child(
                        crate::popover::btn_primary(&theme, if last { "Submit" } else { "Next" })
                            .id("wizard-submit")
                            .px(px(16.0))
                            .when(!can_advance, |el| el.opacity(0.4))
                            .on_click(cx.listener(|this, _, _, cx| this.wizard_advance(cx))),
                    ),
            )
            .child(
                div()
                    .id("wizard-dismiss")
                    .role(gpui::Role::Button)
                    .aria_label("Close without answering")
                    .absolute()
                    .top(px(12.0))
                    .right(px(12.0))
                    .size(px(28.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .cursor_pointer()
                    .bg(motion::hover_blend(
                        &dismiss_hover_key,
                        gpui::transparent_black(),
                        crate::theme::ink(0.10),
                    ))
                    .on_hover(motion::hover_listener(dismiss_hover_key))
                    .tooltip(crate::settings::widgets::text_tooltip(if escape_closes {
                        "Close without answering · Esc"
                    } else {
                        "Close without answering"
                    }))
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.wizard_dismiss(cx);
                    }))
                    .on_a11y_action(gpui::AccessibleAction::Click, {
                        let composer = cx.entity().downgrade();
                        move |_, _, cx| {
                            composer.update(cx, |this, cx| this.wizard_dismiss(cx)).ok();
                        }
                    })
                    .child(
                        crate::icons::icon(crate::icons::CLOSE)
                            .size(px(16.0))
                            .text_color(theme.text_muted),
                    ),
            );
        crate::frost::frosted(COMPOSER_RADIUS, crate::frost::MENU_BLUR, panel).into_any_element()
    }

    fn toggle_dictation(&mut self, refocus: bool, cx: &mut Context<Self>) {
        use crate::dictation::Phase;
        if !crate::dictation::enabled(cx) && !self.input.read(cx).dictation.phase.active() {
            return;
        }

        if self.wizard.is_some()
            || self.queue_edit_finishing
            || self.queue_edit_pending_id.is_some()
            || self.sending
            || self.input.read(cx).read_only
        {
            return;
        }
        self.input
            .update(cx, |input, cx| match input.dictation.phase {
                Phase::Requesting => {
                    input.cancel_dictation();
                    cx.emit(DictationInputEvent::Changed);
                    cx.notify();
                }
                Phase::Listening => {
                    input.finish_dictation(false, cx);
                }

                Phase::Finalizing => {}
                _ if input.marked_range.is_some() => {
                    input.dictation.phase = Phase::Unavailable(
                        "Finish composing the current character before starting dictation.".into(),
                    );
                    cx.emit(DictationInputEvent::Changed);
                }
                _ => {
                    if let Some(service) = crate::dictation::start(cx) {
                        input.begin_dictation(service, cx);
                    }
                }
            });
        self.focus_pending |= refocus;
        cx.notify();
    }

    fn press_dictation(&mut self, source: HoldSource, cx: &mut Context<Self>) {
        use crate::dictation::Phase;
        let phase = self.input.read(cx).dictation.phase.clone();

        if phase.active()
            && self
                .dictation_hold
                .as_ref()
                .is_some_and(|hold| hold.source == source)
        {
            return;
        }
        self.dictation_hold = None;
        match phase {
            Phase::Finalizing => {}
            Phase::Requesting | Phase::Listening => {
                self.dictation_hold = Some(DictationHold {
                    source,
                    started: None,
                });
            }
            _ => {
                self.toggle_dictation(source != HoldSource::Button, cx);
                if self.input.read(cx).dictation.phase.active() {
                    self.dictation_hold = Some(DictationHold {
                        source,
                        started: Some(Instant::now()),
                    });
                }
            }
        }
    }

    fn release_dictation(&mut self, source: HoldSource, cx: &mut Context<Self>) {
        use crate::dictation::Phase;
        if self
            .dictation_hold
            .as_ref()
            .is_none_or(|hold| hold.source != source)
        {
            return;
        }
        let tapped = self
            .dictation_hold
            .take()
            .and_then(|hold| hold.started)
            .is_some_and(|started| started.elapsed() < DICTATION_TAP);
        self.input
            .update(cx, |input, cx| match input.dictation.phase {
                Phase::Requesting if crate::dictation::permission_pending() => {
                    input.cancel_dictation();
                    cx.emit(DictationInputEvent::Changed);
                    cx.notify();
                }
                Phase::Requesting | Phase::Listening if tapped => {
                    input.cancel_dictation();
                    input.dictation.phase = Phase::Tapped;
                    cx.emit(DictationInputEvent::Changed);
                    cx.notify();
                }
                Phase::Requesting | Phase::Listening => {
                    input.finish_dictation(false, cx);
                }
                _ => {}
            });

        self.focus_pending |= source == HoldSource::Pointer;
        cx.notify();
    }

    fn render_dictation_button(
        &self,
        t: f32,
        frame: Option<&VoiceFrame>,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        use crate::dictation::{Phase, glass, waveform::Mode};
        if !crate::dictation::enabled(cx) || self.wizard.is_some() {
            return None;
        }
        let theme = Theme::of(cx).clone();
        let phase = self.input.read(cx).dictation.phase.clone();
        let active = phase.active();
        let label = phase.action_label().to_owned();
        let live = frame.is_some_and(|f| f.mode == Mode::Live);
        let glow = frame.map_or(0.0, |f| f.level * f.level.sqrt());

        let busy = matches!(phase, Phase::Requesting | Phase::Finalizing)
            || (!active && frame.is_some_and(|f| f.mode != Mode::Live));
        let tooltip = label.clone();
        let composer = cx.entity().downgrade();

        let hover_key: SharedString = format!("composer-dictation-{}", cx.entity_id()).into();
        let centered = || {
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
        };
        let button = div()
            .id("composer-dictation")
            .debug_selector(|| "composer-dictation".into())
            .relative()
            .size(px(28.0))
            .flex_none()
            .rounded_full()
            .role(Role::Button)
            .aria_label(label)
            .aria_toggled(if active {
                gpui::Toggled::True
            } else {
                gpui::Toggled::False
            })
            .tab_index(0)
            .cursor_pointer()
            .on_hover(motion::hover_listener(hover_key.clone()))
            .when(t <= 0.0, |el| {
                el.bg(motion::hover_blend(
                    &hover_key,
                    gpui::transparent_black(),
                    crate::theme::ink(0.10),
                ))
            })
            .when(t > 0.0, |el| {
                glass::accent(el, &theme, t, glow).hover(|style| style.opacity(0.85))
            })
            .focus_visible(|style| style.border_1().border_color(theme.accent))
            .tooltip(crate::settings::widgets::text_tooltip(tooltip))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.press_dictation(HoldSource::Pointer, cx)),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.release_dictation(HoldSource::Pointer, cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.release_dictation(HoldSource::Pointer, cx)),
            )
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    cx.stop_propagation();
                    if !event.is_held {
                        this.press_dictation(HoldSource::Button, cx);
                    }
                }
            }))
            .on_key_up(cx.listener(|this, event: &KeyUpEvent, _, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    cx.stop_propagation();
                    this.release_dictation(HoldSource::Button, cx);
                }
            }))
            .on_a11y_action(gpui::AccessibleAction::Click, move |_, _, cx| {
                composer
                    .update(cx, |this, cx| this.toggle_dictation(true, cx))
                    .ok();
            })
            .when(t < 1.0, |el| {
                let scale = 1.0 - 0.75 * t;
                el.child(
                    centered().child(
                        crate::icons::icon(crate::icons::MICROPHONE)
                            .size(px(18.0))
                            .text_color(theme.text_muted.opacity(1.0 - t))
                            .with_transformation(gpui::Transformation::scale(gpui::size(
                                scale, scale,
                            ))),
                    ),
                )
            })
            .when(t > 0.0 && busy, |el| {
                el.child(
                    centered()
                        .opacity(t)
                        .child(crate::loaders::mini_mono_spinner(
                            "dictation-progress",
                            2.0,
                            theme.on_accent,
                            cx.entity_id(),
                            cx,
                        )),
                )
            })
            .when(t > 0.0 && !busy, |el| {
                let side = 9.0 * (0.25 + 0.75 * t) * if live { 1.0 + 0.08 * glow } else { 1.0 };
                el.child(
                    centered().child(
                        div()
                            .size(px(side))
                            .rounded(px(2.5))
                            .bg(theme.on_accent.opacity(t)),
                    ),
                )
            });
        Some(button.into_any_element())
    }

    fn dismiss_dictation(&mut self, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| {
            input.cancel_dictation();
            cx.emit(DictationInputEvent::Changed);
            cx.notify();
        });
        self.focus_pending = true;
        cx.notify();
    }

    fn dictation_action_button(
        &self,
        active: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let theme = Theme::of(cx);
        let action_label = if active {
            "Cancel dictation"
        } else {
            "Dismiss dictation message"
        };
        let composer = cx.entity().downgrade();
        div()
            .id("dictation-dismiss")
            .debug_selector(|| "dictation-dismiss".into())
            .role(Role::Button)
            .aria_label(action_label)
            .tab_index(0)
            .flex_none()
            .h(px(24.0))
            .px(px(8.0))
            .flex()
            .items_center()
            .rounded_full()
            .text_color(theme.text_muted)
            .cursor_pointer()
            .hover(|s| s.bg(theme.surface_raised_hover).text_color(theme.text))
            .focus_visible(|s| s.border_1().border_color(theme.accent))
            .on_click(cx.listener(|this, _, _, cx| this.dismiss_dictation(cx)))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    cx.stop_propagation();
                    this.dismiss_dictation(cx);
                }
            }))
            .on_a11y_action(gpui::AccessibleAction::Click, move |_, _, cx| {
                composer
                    .update(cx, |this, cx| this.dismiss_dictation(cx))
                    .ok();
            })
    }

    fn render_dictation_status(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let phase = self.input.read(cx).dictation.phase.clone();
        if phase.active() {
            return None;
        }
        let (title, detail) = phase.status()?;
        let (title, detail) = (title.to_owned(), detail.to_owned());
        let phase = &phase;
        let failed = matches!(
            phase,
            crate::dictation::Phase::Denied(_)
                | crate::dictation::Phase::Unavailable(_)
                | crate::dictation::Phase::Failed(_)
        );
        let theme = Theme::of(cx);
        Some(
            motion::fade_in(
                "dictation-message-enter",
                div()
                    .id("dictation-status")
                    .flex()
                    .items_start()
                    .gap(px(8.0))
                    .px(px(12.0))
                    .text_size(px(12.0))
                    .line_height(px(18.0))
                    .child(
                        div()
                            .flex_none()
                            .mt(px(6.0))
                            .size(px(6.0))
                            .rounded_full()
                            .bg(if failed {
                                theme.warning
                            } else {
                                theme.text_faint
                            }),
                    )
                    .child(
                        div()
                            .id("dictation-live-status")
                            .role(Role::Status)
                            .aria_label(format!("{title}. {detail}"))
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_wrap()
                            .gap_x(px(8.0))
                            .child(div().text_color(theme.text).child(title))
                            .child(div().min_w_0().text_color(theme.text_muted).child(detail)),
                    )
                    .child(
                        self.dictation_action_button(false, cx)
                            .mt(px(-3.0))
                            .child("Dismiss"),
                    ),
            )
            .into_any_element(),
        )
    }

    fn update_voice(&mut self, window: &mut Window, cx: &App) -> (f32, Option<VoiceFrame>) {
        use crate::dictation::{Phase, waveform::Mode};
        let now = Instant::now();
        let reduced = motion::reduced_motion(cx);
        let dictation = &self.input.read(cx).dictation;
        let active = dictation.phase.active();
        self.voice_tween
            .retarget(if active { 1.0 } else { 0.0 }, now, reduced);
        let t = self.voice_tween.value(now);
        if active {
            let meter = &dictation.meter;
            let mode = match dictation.phase {
                Phase::Listening => Mode::Live,
                Phase::Finalizing if meter.since_start(now).is_some() => Mode::Processing,
                _ => Mode::Waiting,
            };
            let label = dictation
                .phase
                .status()
                .map(|(title, detail)| format!("{title}. {detail}"))
                .unwrap_or_default();
            self.voice_last = Some(VoiceFrame {
                label,
                mode,
                bars: meter.bars(now, !reduced),
                level: if mode == Mode::Live {
                    meter.level(now)
                } else {
                    0.0
                },
                elapsed: meter.since_start(now).map(|_| meter.elapsed(now)),
            });
        } else if t <= 0.0 {
            self.voice_last = None;
        }
        if !reduced && (active || !self.voice_tween.settled(now)) {
            window.request_animation_frame();
        }
        (t, self.voice_last.clone())
    }

    fn render_voice_track(
        &self,
        t: f32,
        frame: &VoiceFrame,
        left: f32,
        right: f32,
        top: f32,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        use crate::dictation::{glass, waveform};
        let theme = Theme::of(cx).clone();
        let animate = !motion::reduced_motion(cx);
        let active = self.input.read(cx).dictation.phase.active();
        let live = frame.mode == waveform::Mode::Live && active;
        let clock = frame.elapsed.map(|elapsed| {
            let limit = Duration::from_secs(space_voice::MAX_SECONDS as u64);
            div()
                .flex_none()
                .font_family(theme.font_mono.clone())
                .text_size(px(11.0))
                .opacity(t)
                .text_color(if live && elapsed + VOICE_LIMIT_WARNING >= limit {
                    theme.warning
                } else if live {
                    theme.text_muted
                } else {
                    theme.text_faint
                })
                .child(waveform::clock(elapsed))
        });
        let track = glass::light(
            div()
                .id("dictation-live-status")
                .role(Role::Status)
                .aria_label(frame.label.clone())
                .h_full()
                .w(gpui::relative(t.max(0.0)))
                .min_w(px(VOICE_TRACK_HEIGHT * t.min(1.0)))
                .rounded_full()
                .overflow_hidden()
                .flex()
                .items_center()
                .gap(px(10.0))
                .pl(px(12.0))
                .pr(px(12.0)),
            &theme,
            t,
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .h(px(16.0))
                .flex()
                .child(waveform::waveform(
                    frame.bars.clone(),
                    frame.mode,
                    waveform::Paint {
                        ink: theme.text.opacity(0.8),
                        quiet: theme.text_faint.opacity(0.5),
                    },
                    waveform::Phase {
                        intro: t,
                        collapse: if active { 0.0 } else { 1.0 - t },
                    },
                    animate,
                )),
        )
        .children(clock);
        div()
            .id("dictation-track")
            .absolute()
            .left(px(left))
            .right(px(right))
            .top(px(top))
            .h(px(VOICE_TRACK_HEIGHT))
            .flex()
            .justify_end()
            .occlude()
            .child(track)
            .into_any_element()
    }

    fn render_send_button(
        &mut self,
        mode: SendButtonMode,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = Theme::of(cx);

        match mode {
            SendButtonMode::Stop => div()
                .id("composer-stop")
                .size(px(28.0))
                .flex_none()
                .rounded_full()
                .bg(theme.text)
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|s| s.opacity(0.85))
                .on_click(cx.listener(|this, _, _, cx| this.interrupt_selected(cx)))
                .tooltip(crate::settings::widgets::text_tooltip("Stop"))
                .child(div().size(px(11.0)).rounded(px(3.0)).bg(theme.bg))
                .into_any_element(),
            SendButtonMode::Send | SendButtonMode::Queue => {
                let blocked = self.send_blocked(cx);
                send_circle("composer-send", blocked, theme)
                    .when(!blocked, |el| {
                        el.on_click(cx.listener(|this, _, _, cx| this.on_submit(cx)))
                    })
                    .tooltip(crate::settings::widgets::text_tooltip(
                        if mode == SendButtonMode::Queue {
                            "Queue message"
                        } else {
                            "Send message"
                        },
                    ))
                    .into_any_element()
            }
        }
    }
}

pub(crate) fn send_circle(
    id: &'static str,
    blocked: bool,
    theme: &Theme,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .size(px(28.0))
        .flex_none()
        .rounded_full()
        .bg(theme.text)
        .flex()
        .items_center()
        .justify_center()
        .when(blocked, |el| el.opacity(0.35))
        .when(!blocked, |el| {
            el.cursor_pointer().hover(|s| s.opacity(0.85))
        })
        .child(
            crate::icons::icon(crate::icons::ARROW_UP)
                .size(px(14.0))
                .text_color(theme.bg),
        )
}

impl crate::popover::ScrollRailHost for Composer {
    fn rail_bar(&mut self) -> &mut crate::popover::MenuScrollbarState {
        &mut self.popup_bar
    }

    fn rail_scroll(&self) -> Option<gpui::ScrollHandle> {
        self.active_popup_scroll()
    }
}

impl Focusable for Composer {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

impl Render for Composer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.dictation_blur.is_none() {
            let focus = self.dictation_focus.clone();
            self.dictation_blur = Some(cx.on_focus_out(&focus, window, |this, _, _, cx| {
                this.input.update(cx, |input, cx| {
                    if !input.dictation.phase.active() {
                        return;
                    }
                    if input.dictation.phase == crate::dictation::Phase::Requesting
                        && crate::dictation::permission_pending()
                    {
                        return;
                    }
                    input.cancel_dictation();
                    cx.emit(DictationInputEvent::Changed);
                    cx.notify();
                });
            }));
        }
        if self.dictation_activation.is_none() {
            self.dictation_activation =
                Some(cx.observe_window_activation(window, |this, window, cx| {
                    if !window.is_window_active() {
                        this.input.update(cx, |input, cx| {
                            if !input.dictation.phase.active() {
                                return;
                            }

                            if input.dictation.phase == crate::dictation::Phase::Requesting
                                && crate::dictation::permission_pending()
                            {
                                return;
                            }
                            input.cancel_dictation();
                            cx.notify();
                        });
                        cx.notify();
                    }
                }));
        }
        if self.focus_pending {
            self.focus_pending = false;
            let focus = self.input.focus_handle(cx);
            window.focus(&focus, cx);
        }
        let theme = Theme::of(cx).clone();
        let wizard_active = self.wizard.is_some();
        if self.mention.token.is_some()
            && (wizard_active || !self.input.focus_handle(cx).is_focused(window))
        {
            self.reset_mention(None, cx);
        }
        if self.slash.token.is_some()
            && (wizard_active || !self.input.focus_handle(cx).is_focused(window))
        {
            self.reset_slash(None, cx);
        }
        let mode = self.button_mode(cx);

        self.input.update(cx, |input, cx| {
            if input.needs_measure && input.last_width > 0.0 {
                let mut style = window.text_style();
                style.font_family = theme.font_sans.clone();
                style.font_size = crate::typography::ui_rems(INPUT_TEXT_SIZE).into();
                style.color = if input.content.is_empty() {
                    theme.text_faint
                } else {
                    theme.text
                };
                input.layout_text(px(input.last_width), &style, window, cx);
            }
        });
        let (text_width, has_newline, content_height, last_width, epoch) = {
            let input = self.input.read(cx);
            (
                input.measured_text_width(),
                input.has_newline(),
                input.measured_content_height(),
                input.last_width,
                input.layout_epoch,
            )
        };
        let now = Instant::now();

        let measured_since_flip = epoch > self.flip_epoch && last_width > 0.0;
        if measured_since_flip {
            if self.last_seen_width > 0.0 && (last_width - self.last_seen_width).abs() > 0.5 {
                self.width_changed_at = Some(now);
            }
            self.last_seen_width = last_width;
            if self.expanded_mode {
                if self.expanded_anchor <= 0.0 {
                    self.expanded_anchor = last_width;
                }
            } else {
                self.compact_capacity = last_width - 8.0;
            }
        }
        let resizing = self
            .width_changed_at
            .is_some_and(|t| now.duration_since(t) < Duration::from_millis(RESIZE_SETTLE_MS));
        if resizing && self.settle_task.is_none() {
            self.settle_task = Some(cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(RESIZE_SETTLE_MS + 20))
                    .await;
                this.update(cx, |composer, cx| {
                    composer.settle_task = None;
                    cx.notify();
                })
                .ok();
            }));
        }

        let capacity = if !self.expanded_mode {
            if last_width > 0.0 {
                last_width - 8.0
            } else {
                f32::MAX
            }
        } else if self.compact_capacity > 0.0 {
            if self.expanded_anchor > 0.0 && last_width > 0.0 {
                self.compact_capacity + (last_width - self.expanded_anchor)
            } else {
                self.compact_capacity
            }
        } else {
            f32::MAX
        };
        let next = composer_flip(
            self.expanded_mode,
            text_width,
            capacity,
            has_newline,
            resizing,
        );
        let committed_flip = next != self.expanded_mode && measured_since_flip;
        if committed_flip {
            self.expanded_mode = next;
            self.flip_epoch = epoch;
            self.expanded_anchor = 0.0;

            self.last_seen_width = 0.0;
        }

        let new_chat = self.state.read(cx).selected_chat.is_none();

        let now_ms = self.morph_clock.elapsed().as_secs_f32() * 1000.0 / motion::speed_scale();
        let route_snap = self
            .route_snap_until
            .is_some_and(|until| Instant::now() < until);
        let dock_height_changed = std::mem::take(&mut self.dock_height_changed);
        self.flip_morph = if dock_height_changed
            || self.dock_frame.is_some_and(|frame| frame.active)
            || self.dock_reflow.active()
        {
            None
        } else {
            flip_morph_step(
                self.flip_morph,
                committed_flip && !new_chat,
                self.last_rendered_height,
                now_ms,
                motion::reduced_motion(cx),
                route_snap,
            )
        };
        let expanded = self.expanded_mode;

        let failure = self.visible_failure();
        let queue_notice = self.current_link_notice(cx);
        let queue_notice_glyph = queue_notice.as_ref().map(|notice| match notice.glyph {
            NoticeGlyph::Spinner => crate::loaders::mini_mono_spinner(
                "composer-link-spinner",
                2.0,
                theme.text_muted,
                cx.entity_id(),
                cx,
            )
            .into_any_element(),
            NoticeGlyph::Dot | NoticeGlyph::WarningDot => div()
                .size(px(5.0))
                .rounded_full()
                .bg(if notice.glyph == NoticeGlyph::WarningDot {
                    theme.warning
                } else {
                    theme.text_faint
                })
                .into_any_element(),
        });

        let container = div()
            .w_full()
            .max_w(px(self.last_available_width.unwrap_or(COMPOSER_MAX_WIDTH)))
            .mx_auto()
            .flex()
            .flex_col()
            .gap(px(Theme::SPACE_SM))
            .px(px(Theme::SPACE_LG))
            .pb(px(Theme::SPACE_LG))
            .when_some(failure, |el, message| {
                let offline = message.as_ref() == "Engine not connected";
                el.child(
                    notice_chip(
                        &theme,
                        offline,
                        if offline { "Warning" } else { "Error" },
                        message,
                        NoticeChipIcon::Plain,
                    )
                    .id("composer-failure")
                    .mx(px(4.0))
                    .mt(px(6.0))
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.failure = None;
                        this.failure_key = None;
                        cx.notify();
                    })),
                )
            })
            .when_some(
                queue_notice.zip(queue_notice_glyph),
                |el, (notice, glyph)| {
                    el.child(crate::motion::fade_in(
                        "composer-queue-notice",
                        div()
                            .id("composer-queue-notice")
                            .mx(px(8.0))
                            .mt(px(6.0))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .text_size(px(11.0))
                            .line_height(px(14.0))
                            .text_color(theme.text_faint)
                            .child(glyph)
                            .child(div().min_w_0().truncate().child(notice.text)),
                    ))
                },
            );

        if wizard_active {
            let wizard = self.render_wizard(cx);
            return container.child(motion::fade_quick("composer-wizard", div().child(wizard)));
        }

        let show_queue_latest_shortcut = self.queue_shortcut_revealed
            && self.editing_queued.is_none()
            && !self.pickers.read(cx).is_open()
            && !composer_has_content(
                self.input.read(cx).text(),
                self.staged().len() + self.staged_appshots().len(),
                self.staged_comments(cx).len(),
            );

        let has_queue = !self.state.read(cx).queue.is_empty();
        let todo = self.render_todo_panel(has_queue, window, cx);
        let trays_below = usize::from(has_queue) + usize::from(todo.is_some());
        let container = container.when_some(
            self.render_background_tray(trays_below, window, cx),
            |el, tray| el.child(motion::fade_quick("composer-background", div().child(tray))),
        );
        let container = container.when_some(todo, |el, panel| {
            el.child(motion::fade_quick("composer-todo", div().child(panel)))
        });
        let container = container.when_some(
            self.render_queue_panel(show_queue_latest_shortcut, window, cx),
            |el, panel| {
                el.child(motion::fade_quick(
                    "composer-queue",
                    div()
                        .mx(px(QUEUE_SIDE_INSET))
                        .mb(px(-(Theme::SPACE_SM + QUEUE_COMPOSER_OVERLAP)))
                        .child(panel),
                ))
            },
        );

        let container = container.when(self.editing_queued.is_some(), |el| {
            el.on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape"
                    && this.mention.token.is_none()
                    && this.slash.token.is_none()
                    && this.cancel_queue_edit(cx)
                {
                    cx.stop_propagation();
                }
            }))
        });

        let session_expanded = expanded;
        let expanded = expanded || new_chat;
        let dock_amount = self.dock_frame.map_or(0.0, |frame| frame.amount);
        let mut dock_layout = crate::composer_dock::DockLayout {
            hero_height: composer_total_height(content_height),
            thread_height: if session_expanded {
                (content_height + TEXTAREA_PAD_V).clamp(TEXTAREA_MIN - 16.0, TEXTAREA_MAX)
                    + ACTIONS_ROW_HEIGHT
                    + PILL_BORDER_V
            } else {
                COMPACT_TOTAL_HEIGHT
            },
            extra_height: 0.0,
            compact: !session_expanded,
        };

        let staged_count = self.tiled_attachments(cx).len();

        let strip_width_hint =
            self.last_available_width.unwrap_or(COMPOSER_MAX_WIDTH) - 2.0 * Theme::SPACE_LG - 2.0;
        let appshot_count = self.staged_appshots().len();
        let strip_h = attachment_strip_height(staged_count, strip_width_hint);
        let comment_strip_h = comment_strip_height(self.staged_comments(cx).len());
        let base_height = if self.dock_frame.is_some() {
            dock_layout.height(dock_amount)
        } else if expanded {
            composer_total_height(content_height)
        } else {
            COMPACT_TOTAL_HEIGHT
        };
        let target_height =
            base_height + strip_h + appshot_strip_height(appshot_count) + comment_strip_h;
        dock_layout.extra_height = strip_h + appshot_strip_height(appshot_count) + comment_strip_h;
        let dock_owns_layout = self.dock_frame.is_some_and(|frame| frame.active)
            || dock_height_changed
            || self.dock_reflow.active();
        let (reflow_height, dock_compact_amount) =
            self.dock_frame.map_or((0.0, dock_amount), |frame| {
                self.dock_reflow
                    .sample(dock_layout, frame, motion::reduced_motion(cx), now)
            });
        let coordinated_route_morph = self
            .flip_morph
            .filter(|m| m.spec == motion::NEW_THREAD_TRANSITION && !m.done(now_ms));

        let new_thread_chrome = self
            .dock_frame
            .map(|frame| frame.selectors())
            .unwrap_or_else(|| {
                coordinated_route_morph.map_or_else(
                    || if new_chat { 1.0 } else { 0.0 },
                    |morph| {
                        let progress = morph.progress(now_ms);
                        if new_chat { progress } else { 1.0 - progress }
                    },
                )
            });
        let (new_thread_chrome_opacity, session_chrome_opacity) = self.dock_frame.map_or_else(
            || route_chrome_opacities(new_thread_chrome),
            |frame| (frame.selectors(), frame.footer()),
        );
        self.height_morph = if dock_owns_layout {
            None
        } else if coordinated_route_morph.is_some() {
            coordinated_route_morph
        } else {
            flip_morph_step(
                self.height_morph,
                (target_height - self.last_target_height).abs() > 0.5,
                self.last_rendered_height,
                now_ms,
                motion::reduced_motion(cx),
                route_snap,
            )
        };
        self.last_target_height = target_height;
        let pill_height = self
            .height_morph
            .map_or(target_height, |m| m.height(target_height, now_ms))
            + reflow_height;
        if self.height_morph.is_some() || self.dock_reflow.active() {
            window.request_animation_frame();
        }
        let (_, morph_t, morphing) = match self.flip_morph {
            Some(m) if !m.done(now_ms) => {
                (m.height(target_height, now_ms), m.progress(now_ms), true)
            }
            _ => (target_height, 1.0, false),
        };
        if !morphing {
            self.flip_morph = None;
        } else {
            window.request_animation_frame();
        }
        self.last_rendered_height = pill_height;
        self.dock_clearance_correction = self.dock_frame.map_or(0.0, |frame| {
            dock_layout.height(if frame.docked { 1.0 } else { 0.0 }) - pill_height
        });

        let layout_morph_t = if dock_owns_layout {
            if expanded {
                1.0 - dock_compact_amount
            } else {
                dock_compact_amount
            }
        } else {
            morph_t
        };
        let text_pt = morph_text_pad(layout_morph_t);
        let surface_radius = COMPOSER_RADIUS - 4.0 * dock_amount;
        let route_to_single_line =
            self.dock_frame.is_some_and(|frame| frame.active) && !session_expanded;
        let textarea_height = (pill_height
            - strip_h
            - appshot_strip_height(appshot_count)
            - comment_strip_h
            - PILL_BORDER_V
            - ACTIONS_ROW_HEIGHT)
            .max(if route_to_single_line {
                INPUT_LINE_HEIGHT + text_pt + 4.0
            } else {
                0.0
            });
        self.input.update(cx, |input, cx| {
            let height = if expanded {
                (textarea_height - text_pt - 4.0).max(0.0)
            } else {
                INPUT_LINE_HEIGHT
            };
            let settled_height = if expanded {
                (base_height - PILL_BORDER_V - ACTIONS_ROW_HEIGHT - TEXTAREA_PAD_V).max(
                    if route_to_single_line {
                        INPUT_LINE_HEIGHT
                    } else {
                        0.0
                    },
                )
            } else {
                INPUT_LINE_HEIGHT
            };
            let resizing = self.height_morph.is_some() || self.dock_reflow.active();
            let top_padding = if expanded { text_pt } else { 0.0 };
            if input.viewport_height != Some(height)
                || input.settled_viewport_height != Some(settled_height)
                || input.resizing != resizing
                || input.overflow_top_padding != top_padding
            {
                input.resizing = resizing;
                input.overflow_top_padding = top_padding;
                input.viewport_height = Some(height);
                input.settled_viewport_height = Some(settled_height);
                cx.notify();
            }
        });

        let send_button = self.render_send_button(mode, cx);
        let (voice_t, voice_frame) = self.update_voice(window, cx);
        let dictating = self.input.read(cx).dictation.phase.active();
        let microphone = self.render_dictation_button(voice_t, voice_frame.as_ref(), cx);
        let attach_action = cx.entity().downgrade();
        let attach_hover_key: SharedString = format!("composer-attach-{}", cx.entity_id()).into();

        let attach = div()
            .id("composer-attach")
            .size(px(28.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .cursor_pointer()
            .bg(motion::hover_blend(
                &attach_hover_key,
                gpui::transparent_black(),
                crate::theme::ink(0.10),
            ))
            .on_hover(motion::hover_listener(attach_hover_key))
            .relative()
            .role(Role::Button)
            .aria_label(if dictating {
                "Cancel dictation"
            } else {
                "Attach images"
            })
            .tab_index(0)
            .focus_visible(|style| style.border_1().border_color(theme.accent))
            .when(dictating, |el| {
                el.debug_selector(|| "dictation-dismiss".into())
            })
            .tooltip(crate::settings::widgets::text_tooltip(if dictating {
                "Cancel dictation"
            } else {
                "Attach images"
            }))
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.input.read(cx).dictation.phase.active() {
                    this.dismiss_dictation(cx);
                } else {
                    this.open_file_picker(cx);
                }
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    cx.stop_propagation();
                    if this.input.read(cx).dictation.phase.active() {
                        this.dismiss_dictation(cx);
                    } else {
                        this.open_file_picker(cx);
                    }
                }
            }))
            .on_a11y_action(gpui::AccessibleAction::Click, move |_, _, cx| {
                attach_action
                    .update(cx, |this, cx| {
                        if this.input.read(cx).dictation.phase.active() {
                            this.dismiss_dictation(cx);
                        } else {
                            this.open_file_picker(cx);
                        }
                    })
                    .ok();
            })
            .when(voice_t < 1.0, |el| {
                let scale = 1.0 - 0.75 * voice_t;
                el.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            crate::icons::icon(crate::icons::PAPERCLIP)
                                .size(px(18.0))
                                .text_color(theme.text_muted.opacity(1.0 - voice_t))
                                .with_transformation(gpui::Transformation::scale(gpui::size(
                                    scale, scale,
                                ))),
                        ),
                )
            })
            .when(voice_t > 0.0, |el| {
                let scale = 0.25 + 0.75 * voice_t;
                el.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            crate::icons::icon(crate::icons::CLOSE)
                                .size(px(16.0))
                                .text_color(theme.text_muted.opacity(voice_t))
                                .with_transformation(gpui::Transformation::scale(gpui::size(
                                    scale, scale,
                                ))),
                        ),
                )
            });

        let strip = self.render_attachment_strip(&theme, cx);
        let appshot_strip = self.render_appshot_strip(&theme, window, cx);
        let comments_chip = self.render_comments_chip(&theme, cx);

        let pill_border = theme.composer_surface_border();

        let pill = div()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    if !this.pickers.read(cx).is_open() {
                        window.focus(&this.input.focus_handle(cx), cx);
                        window.prevent_default();
                    }
                }),
            )
            .rounded(px(surface_radius))
            .border_1()
            .border_color(pill_border)
            .bg(theme.composer_surface_bg())
            .when(!theme.is_frost(), |el| el.shadow_lg());

        let cluster_dy = morph_cluster_dy(layout_morph_t);
        let action_inset = morph_cluster_inset(expanded, layout_morph_t);
        let surface_width = self.last_available_width.map_or_else(
            || {
                self.surface_bounds
                    .get()
                    .map_or(strip_width_hint + PILL_BORDER_V, |bounds| {
                        f32::from(bounds.size.width)
                    })
            },
            |width| (width - 2.0 * Theme::SPACE_LG).max(0.0),
        );
        let model_picker = div()
            .min_w_0()
            .max_w(px(surface_width * 0.45))
            .relative()
            .child(self.pickers.clone());
        #[cfg(test)]
        let model_picker = {
            let measured_model_bounds = self.model_bounds.clone();
            model_picker.child(
                gpui::canvas(
                    move |bounds, _, _| measured_model_bounds.set(Some(bounds)),
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
        };

        let model_action_gap = if microphone.is_some() {
            ACTION_PRIMARY_GAP - 6.0
        } else {
            ACTION_PRIMARY_GAP
        };

        let voice_track = voice_frame
            .as_ref()
            .filter(|_| voice_t > 0.0 && microphone.is_some())
            .map(|frame| {
                let top = if expanded {
                    2.0
                } else {
                    (COMPACT_TOTAL_HEIGHT - PILL_BORDER_V - VOICE_TRACK_HEIGHT) / 2.0 - cluster_dy
                };
                self.render_voice_track(
                    voice_t,
                    frame,
                    action_inset + 28.0 + VOICE_TRACK_GAP,
                    action_inset + 28.0 + ACTION_PRIMARY_GAP + 28.0 + VOICE_TRACK_GAP,
                    top,
                    cx,
                )
            });
        let beneath_voice = 1.0 - voice_t.clamp(0.0, 1.0);
        let model_picker = model_picker.opacity(beneath_voice);
        let body = if expanded {
            pill.h(px(pill_height))
                .overflow_hidden()
                .relative()
                .flex()
                .flex_col()
                .children(comments_chip)
                .children(appshot_strip)
                .children(strip)
                .child(
                    div()
                        .h(px(textarea_height))
                        .flex_none()
                        .overflow_hidden()
                        .px(px(16.0))
                        .pt(px(text_pt))
                        .pb(px(4.0))
                        .child(self.render_input_with_completion()),
                )
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom(px(-cluster_dy))
                        .h(px(ACTIONS_ROW_HEIGHT))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(model_action_gap))
                        .px(px(action_inset))
                        .pt(px(2.0))
                        .pb(px(ACTIONS_BOTTOM_PAD))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(ACTION_UTILITY_GAP))
                                .child(attach),
                        )
                        .child(model_picker)
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .items_center()
                                .gap(px(ACTION_PRIMARY_GAP))
                                .children(microphone)
                                .child(send_button),
                        )
                        .children(voice_track),
                )
        } else {
            let text_glide = if dock_owns_layout {
                collapse_text_glide(dock_layout.hero_height, dock_compact_amount)
            } else {
                match self.flip_morph {
                    Some(m) if morphing => collapse_text_glide(m.from, morph_t),
                    _ => 0.0,
                }
            };
            pill.h(px(pill_height))
                .overflow_hidden()
                .flex()
                .flex_col()
                .justify_end()
                .children(comments_chip)
                .children(appshot_strip)
                .children(strip)
                .child(
                    div()
                        .h(px(COMPACT_TOTAL_HEIGHT - PILL_BORDER_V))
                        .relative()
                        .flex()
                        .flex_row()
                        .items_center()
                        .child(
                            div()
                                .flex_none()
                                .pl(px(action_inset))
                                .relative()
                                .top(px(-cluster_dy))
                                .flex()
                                .items_center()
                                .gap(px(ACTION_UTILITY_GAP))
                                .child(attach),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .px(px(8.0))
                                .relative()
                                .top(px(-text_glide))
                                .opacity(beneath_voice)
                                .child(self.render_input_with_completion()),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .max_w(px(surface_width * 0.45))
                                .relative()
                                .top(px(-cluster_dy))
                                .child(model_picker),
                        )
                        .child(
                            div()
                                .flex_none()
                                .pl(px(model_action_gap))
                                .pr(px(action_inset))
                                .relative()
                                .top(px(-cluster_dy))
                                .flex()
                                .items_center()
                                .gap(px(ACTION_PRIMARY_GAP))
                                .children(microphone)
                                .child(send_button),
                        )
                        .children(voice_track),
                )
        };
        let new_thread_target_selectors = (new_thread_chrome_opacity > 0.0).then(|| {
            self.pickers.update(cx, |pickers, cx| {
                pickers.render_new_thread_target_selectors(cx)
            })
        });
        let new_thread_git_selectors = (new_thread_chrome_opacity > 0.0)
            .then(|| {
                self.pickers.update(cx, |pickers, cx| {
                    pickers.render_new_thread_git_selectors(cx)
                })
            })
            .flatten();
        let has_new_thread_git_selectors = self
            .state
            .read(cx)
            .selected_space_row()
            .is_some_and(|space| space.git_detected);

        let pill_surface = div()
            .relative()
            .id("composer-surface")
            .child(crate::frost::frosted(surface_radius, 16.0, body))
            .child({
                let measured = self.surface_bounds.clone();

                gpui::canvas(
                    move |bounds, _, _| measured.set(Some(bounds)),
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0()
            })
            .children(self.render_file_mention_popup(&theme, cx))
            .children(self.render_slash_popup(&theme, cx));

        let container = if self.dock_frame.is_some() {
            container.relative().child(
                div()
                    .id("dock-target-selectors")
                    .absolute()
                    .top(px(-28.0))
                    .left(px(Theme::SPACE_LG + 10.0))
                    .right(px(Theme::SPACE_LG + 10.0))
                    .h(px(NEW_THREAD_SELECTOR_ROW_HEIGHT))
                    .flex()
                    .items_start()
                    .justify_end()
                    .opacity(new_thread_chrome_opacity)
                    .children(new_thread_target_selectors),
            )
        } else if new_thread_chrome > 0.0 {
            container.child(
                div()
                    .w_full()
                    .h(px(NEW_THREAD_SELECTOR_ROW_HEIGHT * new_thread_chrome))
                    .mb(px(-Theme::SPACE_SM * (1.0 - new_thread_chrome)))
                    .px(px(10.0))
                    .flex()
                    .items_start()
                    .justify_end()
                    .opacity(new_thread_chrome_opacity)
                    .children(new_thread_target_selectors),
            )
        } else {
            container
        };
        let dictation_status = self.render_dictation_status(cx);
        let container = container.child(
            div()
                .track_focus(&self.dictation_focus)
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape"
                        && this.input.read(cx).dictation.phase.active()
                    {
                        this.dismiss_dictation(cx);
                        cx.stop_propagation();
                    }
                }))
                .flex()
                .flex_col()
                .gap(px(Theme::SPACE_SM))
                .child(pill_surface)
                .children(dictation_status),
        );

        let session_chrome = 1.0 - new_thread_chrome;
        let bottom_slot = if has_new_thread_git_selectors || self.dock_frame.is_some() {
            1.0
        } else {
            session_chrome
        };
        let container = if bottom_slot > 0.0 {
            let footer = (session_chrome_opacity > 0.0 && !self.side_chat).then(|| {
                self.pickers
                    .update(cx, |pickers, cx| pickers.render_footer(cx))
            });
            if session_chrome_opacity > 0.0 {
                let resolved = (!self.side_chat).then(|| self.pickers.read(cx).resolved(cx));
                let harness = resolved.as_ref().and_then(|run| run.harness);
                let model = resolved.and_then(|run| run.model);
                self.account_usage
                    .update(cx, |usage, cx| usage.track(harness, model, cx));
            }
            container.child(
                div()
                    .w_full()
                    .h(px(SESSION_FOOTER_HEIGHT * bottom_slot))
                    .mt(px(-Theme::SPACE_SM * (1.0 - bottom_slot)))
                    .mb(px(-Theme::SPACE_SM * bottom_slot))
                    .relative()
                    .when(new_thread_chrome_opacity > 0.0, |slot| {
                        slot.child(
                            div()
                                .absolute()
                                .inset_0()
                                .px(px(10.0))
                                .flex()
                                .items_center()
                                .opacity(new_thread_chrome_opacity)
                                .children(new_thread_git_selectors),
                        )
                    })
                    .when(session_chrome_opacity > 0.0, |slot| {
                        slot.child(
                            div()
                                .absolute()
                                .inset_0()
                                .w_full()
                                .h(px(SESSION_FOOTER_HEIGHT))
                                .flex()
                                .items_center()
                                .opacity(session_chrome_opacity)
                                .child(div().flex_1().min_w_0().children(footer.flatten()))
                                .child(
                                    div()
                                        .flex_none()
                                        .pl(px(4.0))
                                        .pr(px(10.0))
                                        .child(self.account_usage.clone()),
                                ),
                        )
                    }),
            )
        } else {
            container
        };

        if let Some(preview) = self.preview.clone() {
            if std::mem::take(&mut self.preview_focus_pending) {
                window.focus(&self.preview_focus, cx);
            }
            let weak = cx.weak_entity();
            return container.child(attachments::lightbox(
                window,
                &preview,
                &self.preview_focus,
                move |window, cx| {
                    if let Ok(input_focus) = weak.update(cx, |this, cx| {
                        this.preview = None;
                        cx.notify();
                        this.input.read(cx).focus_handle.clone()
                    }) {
                        window.focus(&input_focus, cx);
                    }
                },
                cx,
            ));
        }
        container
    }
}

#[cfg(test)]
mod modal_selection_tests;

#[cfg(test)]
mod attachment_chip_tests;

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn composer_focus_window(
        cx: &mut gpui::TestAppContext,
    ) -> (tempfile::TempDir, gpui::WindowHandle<Composer>) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            gpui_base::init(cx);
            cx.set_global(Theme::dark());
            crate::app_menus::init(cx);
            crate::history::init(
                Default::default(),
                Default::default(),
                Default::default(),
                Default::default(),
                cx,
            );
            crate::settings::init(crate::settings::UiSettings::default(), dir.path(), cx);
        });
        let window = cx.add_window(|_, cx| {
            let state = cx.new(|_| AppState::new());
            Composer::new(state, cx)
        });
        cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear())
            .unwrap();
        (dir, window)
    }

    fn with_composer_input(
        cx: &mut gpui::TestAppContext,
        test: impl FnOnce(&mut ComposerInput, &mut Window, &mut Context<ComposerInput>),
    ) {
        let (_dir, handle) = composer_focus_window(cx);
        handle
            .update(cx, |composer, window, cx| {
                composer
                    .input
                    .update(cx, |input, cx| test(input, window, cx));
            })
            .unwrap();
    }

    #[gpui::test]
    fn shift_backspace_deletes_text_and_selection_in_all_input_contexts(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_base::init(cx);
            cx.set_global(Theme::dark());
            init(cx, ComposerSendBehavior::default());
        });
        for context in [
            GENERIC_COMPOSER_CONTEXT,
            MESSAGE_COMPOSER_CONTEXT,
            PALETTE_SEARCH_CONTEXT,
        ] {
            let handle = cx.add_window(|window, cx| {
                let mut input = ComposerInput::with_context("", context, cx);
                input.set_text("café", cx);
                window.focus(&input.focus_handle, cx);
                input
            });
            cx.update_window(handle.into(), |_, window, cx| window.draw(cx).clear())
                .unwrap();
            cx.simulate_keystrokes(handle.into(), "shift-backspace");
            handle
                .update(cx, |input, _, cx| {
                    assert_eq!(input.text(), "caf", "{context}");
                    input.set_text("hello world", cx);
                    input.move_to(6, cx);
                    input.extend_selection(11, cx);
                })
                .unwrap();
            cx.simulate_keystrokes(handle.into(), "shift-backspace");
            handle
                .update(cx, |input, _, cx| {
                    assert_eq!(input.text(), "hello ", "{context}");
                    input.set_text("", cx);
                })
                .unwrap();
            cx.simulate_keystrokes(handle.into(), "shift-backspace");
            assert_eq!(
                handle
                    .read_with(cx, |input, _| input.text().to_owned())
                    .unwrap(),
                ""
            );
        }
    }

    #[gpui::test]
    fn dock_morph_restores_skinny_height_with_a_continuous_editor_origin(
        cx: &mut gpui::TestAppContext,
    ) {
        let (_dir, handle) = composer_focus_window(cx);
        let input = handle
            .read_with(cx, |composer, _| composer.input.clone())
            .unwrap();

        for compact_picker in [false, true] {
            cx.update(|cx| {
                crate::settings::update(crate::settings::SavePolicy::Debounced, cx, |settings| {
                    settings.compact_model_picker = compact_picker;
                });
            });
            for thread_width in [436.0, 592.0, 768.0, 1232.0] {
                for docked in [true, false] {
                    let amounts = if docked {
                        [0.0, 0.2, 0.6, 0.98, 1.0]
                    } else {
                        [1.0, 0.98, 0.6, 0.2, 0.0]
                    };
                    for amount in amounts {
                        let outer_width = motion::lerp(COMPOSER_MAX_WIDTH, thread_width, amount);
                        cx.update(|cx| {
                        handle
                            .update(cx, |composer, window, cx| {
                                window.resize(size(px(outer_width), px(800.0)));
                                composer.set_available_width(outer_width, cx);
                                composer.state.update(cx, |state, _| {
                                    state.selected_chat = docked.then(|| "chat".into());
                                });
                                composer.on_state_changed(cx);
                                composer
                                    .input
                                    .update(cx, |input, cx| input.set_text("Hi", cx));
                                composer.expanded_mode = false;
                                let mut frame = crate::composer_dock::DockFrame::settled(docked);
                                frame.amount = amount;
                                frame.active = amount != if docked { 1.0 } else { 0.0 };
                                composer.set_dock_frame(frame, cx);
                            })
                            .unwrap();
                        cx.update_window(handle.into(), |_, window, cx| {
                            window.refresh();
                            window.draw(cx).clear();
                        })
                        .unwrap();

                        handle.read_with(cx, |composer, cx| {
                        assert_eq!(composer.input, input);
                        let surface = composer.surface_bounds.get().unwrap();
                        assert!((f32::from(surface.size.width) - (outer_width - 2.0 * Theme::SPACE_LG)).abs() <= 1.0,
                            "surface width clipped: docked={docked}, amount={amount}, outer={outer_width}, surface={surface:?}");
                        let origin = input.read(cx).last_bounds.unwrap().origin;
                        assert!((f32::from(origin.y - surface.top()) - (17.0 - 4.0 * amount)).abs() <= 1.0,
                            "editor jumped: docked={docked}, amount={amount}, origin={origin:?}, surface={surface:?}");
                        let model = composer.model_bounds.get().unwrap();
                        let inset = motion::lerp(12.0, 8.0, amount);
                        let expected_right = surface.right() - px(1.0 + inset + 28.0 + ACTION_PRIMARY_GAP);
                        assert!((f32::from(model.right() - expected_right)).abs() <= 1.0,
                            "model must stay right aligned: compact_picker={compact_picker}, docked={docked}, amount={amount}, actual={model:?}, expected={expected_right:?}");
                        let expected = if docked { COMPACT_TOTAL_HEIGHT } else { COMPOSER_MIN_HEIGHT };
                        assert!((composer.last_rendered_height + composer.dock_clearance_correction - expected).abs() < 0.1);
                        assert!((composer.last_rendered_height - motion::lerp(COMPOSER_MIN_HEIGHT, COMPACT_TOTAL_HEIGHT, amount)).abs() < 0.1);
                            }).unwrap();
                        });
                    }
                }
            }
        }
    }

    #[gpui::test]
    fn dock_reflow_paints_attachment_wrap_without_a_height_jump(cx: &mut gpui::TestAppContext) {
        let (_dir, handle) = composer_focus_window(cx);
        let png = base64::Engine::decode(&base64::engine::general_purpose::STANDARD,
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aF1cAAAAASUVORK5CYII=").unwrap();
        handle
            .update(cx, |composer, _, cx| {
                composer
                    .state
                    .update(cx, |state, _| state.selected_chat = Some("chat".into()));
                composer.on_state_changed(cx);
                composer.attachments.insert(
                    composer.current_key.clone(),
                    (0..10)
                        .map(|i| {
                            attachments::stage_png_bytes(format!("image-{i}.png"), png.clone())
                        })
                        .collect(),
                );
                composer.set_available_width(698.0, cx);
                composer.set_dock_frame(crate::composer_dock::DockFrame::settled(true), cx);
                composer
                    .input
                    .update(cx, |input, cx| input.set_text("Hi", cx));
            })
            .unwrap();
        let mut frame = crate::composer_dock::DockFrame::settled(true);
        frame.active = true;
        frame.amount = 0.4;
        handle
            .update(cx, |composer, _, cx| composer.set_dock_frame(frame, cx))
            .unwrap();
        let before = handle
            .read_with(cx, |composer, _| composer.last_rendered_height)
            .unwrap();

        cx.update(|cx| {
            handle
                .update(cx, |composer, _, cx| {
                    composer.set_available_width(697.0, cx)
                })
                .unwrap();
            cx.update_window(handle.into(), |_, window, cx| {
                window.refresh();
                window.draw(cx).clear();
            })
            .unwrap();
            handle
                .read_with(cx, |composer, cx| {
                    assert_eq!(composer.staged().len(), 10);
                    assert_eq!(attachment_strip_height(10, 698.0 - 34.0), 68.0);
                    assert_eq!(attachment_strip_height(10, 697.0 - 34.0), 132.0);
                    let surface = composer.surface_bounds.get().unwrap();
                    assert!(
                        (f32::from(surface.size.height) - before).abs() <= 1.0,
                        "attachment reflow jumped from {before} to {:?}",
                        surface.size.height
                    );
                    assert!(composer.dock_reflow.active());
                    assert!(composer.height_morph.is_none());
                    assert!(
                        (composer.last_rendered_height + composer.dock_clearance_correction
                            - (COMPACT_TOTAL_HEIGHT + 132.0))
                            .abs()
                            < 0.1,
                        "transcript clearance must reserve the destination height"
                    );
                    assert_eq!(composer.input.read(cx).text(), "Hi");
                })
                .unwrap();
        });
    }

    #[gpui::test]
    fn dock_reflow_keeps_text_growth_and_model_controls_continuous(cx: &mut gpui::TestAppContext) {
        let (_dir, handle) = composer_focus_window(cx);
        handle
            .update(cx, |composer, _, cx| {
                composer
                    .state
                    .update(cx, |state, _| state.selected_chat = Some("chat".into()));
                composer.on_state_changed(cx);
                composer.set_available_width(592.0, cx);
                composer.set_dock_frame(crate::composer_dock::DockFrame::settled(true), cx);
                composer
                    .input
                    .update(cx, |input, cx| input.set_text("Hi", cx));
            })
            .unwrap();
        let mut frame = crate::composer_dock::DockFrame::settled(true);
        frame.active = true;
        frame.amount = 0.7;
        handle
            .update(cx, |composer, _, cx| composer.set_dock_frame(frame, cx))
            .unwrap();
        let (before, model_before) = handle
            .read_with(cx, |composer, _| {
                (
                    composer.last_rendered_height,
                    composer.model_bounds.get().unwrap().left(),
                )
            })
            .unwrap();
        cx.update(|cx| {
            handle
                .update(cx, |composer, _, cx| {
                    composer
                        .input
                        .update(cx, |input, cx| input.set_text("One\nTwo\nThree\nFour", cx));
                })
                .unwrap();
            cx.update_window(handle.into(), |_, window, cx| {
                window.refresh();
                window.draw(cx).clear();
            })
            .unwrap();
            handle
                .read_with(cx, |composer, _| {
                    assert!(composer.expanded_mode);
                    assert!(composer.dock_reflow.active());
                    assert!(composer.flip_morph.is_none());
                    assert!(
                        (composer.last_rendered_height - before).abs() <= 1.0,
                        "text growth jumped from {before} to {}",
                        composer.last_rendered_height
                    );
                    assert!(
                        (f32::from(composer.model_bounds.get().unwrap().left() - model_before))
                            .abs()
                            <= 1.0,
                        "model selector jumped on the compact/expanded commit"
                    );
                })
                .unwrap();
        });
    }

    #[gpui::test]
    fn conversation_resize_reflows_the_live_draft_and_preserves_the_flip(
        cx: &mut gpui::TestAppContext,
    ) {
        let (_dir, handle) = composer_focus_window(cx);
        let draft = "A draft near the compact boundary. ".repeat(2);
        handle
            .update(cx, |composer, window, cx| {
                composer
                    .state
                    .update(cx, |state, _| state.selected_chat = Some("chat".into()));
                composer.on_state_changed(cx);
                composer.route_snap_until = None;
                composer.set_dock_frame(crate::composer_dock::DockFrame::settled(true), cx);
                composer.set_available_width(1232.0, cx);
                window.resize(size(px(1232.0), px(800.0)));
            })
            .unwrap();
        let draw = |cx: &mut gpui::TestAppContext| {
            cx.update_window(handle.into(), |_, window, cx| {
                window.draw(cx).clear();
            })
            .unwrap();
        };
        for _ in 0..3 {
            draw(cx);
        }

        handle
            .update(cx, |composer, _, cx| {
                composer.width_changed_at = None;
                composer.input.update(cx, |input, cx| {
                    input.set_text(draft.clone(), cx);
                    input.selected_range = 2..8;
                });
            })
            .unwrap();
        for _ in 0..3 {
            draw(cx);
        }
        let input = handle
            .read_with(cx, |composer, cx| {
                assert!(
                    !composer.expanded_mode,
                    "draft must fit the wide compact input: text={}, capacity={}",
                    composer.input.read(cx).measured_text_width(),
                    composer.compact_capacity,
                );
                assert!(composer.input.read(cx).measured_text_width() < composer.compact_capacity);
                composer.input.clone()
            })
            .unwrap();

        handle
            .update(cx, |composer, window, cx| {
                composer.set_available_width(592.0, cx);
                window.resize(size(px(592.0), px(800.0)));
            })
            .unwrap();
        for _ in 0..3 {
            draw(cx);
        }
        handle
            .update(cx, |composer, _, _| {
                assert!(
                    composer.expanded_mode,
                    "narrowing must expand the overflowing draft immediately"
                );
                assert!(
                    composer.flip_morph.is_some(),
                    "resize must retain the height/controls morph"
                );
                assert!(composer.last_target_height > COMPACT_TOTAL_HEIGHT);
                composer.morph_clock -= Duration::from_secs(1);
            })
            .unwrap();
        draw(cx);
        handle
            .read_with(cx, |composer, _| {
                let surface = composer.surface_bounds.get().unwrap();
                let model = composer.model_bounds.get().unwrap();
                let right = surface.right() - px(1.0 + 12.0 + 28.0 + ACTION_PRIMARY_GAP);
                assert!(
                    (f32::from(model.right() - right)).abs() <= 1.0,
                    "expanded controls must remain on the right"
                );
            })
            .unwrap();

        handle
            .update(cx, |composer, window, cx| {
                composer.set_available_width(1232.0, cx);
                window.resize(size(px(1232.0), px(800.0)));
            })
            .unwrap();
        for _ in 0..3 {
            draw(cx);
        }
        handle
            .update(cx, |composer, _, _| {
                assert!(
                    composer.expanded_mode,
                    "widening must wait for resize to settle before collapsing"
                );
                composer.width_changed_at =
                    Some(Instant::now() - Duration::from_millis(RESIZE_SETTLE_MS + 1));
            })
            .unwrap();
        draw(cx);
        handle
            .read_with(cx, |composer, cx| {
                assert!(!composer.expanded_mode);
                assert!(composer.flip_morph.is_some());
                assert_eq!(composer.last_target_height, COMPACT_TOTAL_HEIGHT);
                assert_eq!(composer.input, input);
                assert_eq!(input.read(cx).text(), draft);
                assert_eq!(input.read(cx).selected_range, 2..8);
            })
            .unwrap();
    }

    #[gpui::test]
    fn composer_padding_and_file_prompt_restore_focus(cx: &mut gpui::TestAppContext) {
        let (dir, handle) = composer_focus_window(cx);
        let image_path = dir.path().join("attachment.png");
        let png = base64::Engine::decode(&base64::engine::general_purpose::STANDARD,
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aF1cAAAAASUVORK5CYII=").unwrap();
        std::fs::write(&image_path, png).unwrap();
        let input = handle
            .read_with(cx, |composer, _| composer.input.clone())
            .unwrap();
        cx.update_window(handle.into(), |_, window, cx| {
            window.blur();
            window.draw(cx).clear();
            let bounds = input.read(cx).last_bounds.unwrap();

            let position = point(bounds.left() - px(4.0), bounds.center().y);
            window.dispatch_event(
                gpui::PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position,
                    click_count: 1,
                    ..Default::default()
                }),
                cx,
            );
            assert!(input.read(cx).focus_handle.is_focused(window));
            window.dispatch_event(
                gpui::PlatformInput::MouseUp(MouseUpEvent {
                    button: MouseButton::Left,
                    position,
                    ..Default::default()
                }),
                cx,
            );
        })
        .unwrap();
        for accepted in [false, true] {
            handle
                .update(cx, |composer, window, cx| {
                    composer
                        .input
                        .update(cx, |input, cx| input.set_text("Keep this draft", cx));
                    window.blur();
                    composer.open_file_picker(cx);
                })
                .unwrap();
            assert!(cx.did_prompt_for_paths());
            let path = image_path.clone();
            cx.simulate_path_prompt_response(move |_| accepted.then(|| vec![path]));
            cx.run_until_parked();
            cx.update_window(handle.into(), |_, window, cx| {
                window.draw(cx).clear();
                assert!(input.read(cx).focus_handle.is_focused(window));

                assert_eq!(
                    input.read(cx).text(),
                    if accepted {
                        "Keep this draft [Image 1](space-image:1) "
                    } else {
                        "Keep this draft"
                    }
                );
            })
            .unwrap();
            assert_eq!(
                handle
                    .read_with(cx, |composer, _| composer.staged().len())
                    .unwrap(),
                usize::from(accepted)
            );
        }

        handle
            .update(cx, |composer, window, cx| {
                window.blur();
                composer.add_paths(vec![image_path], cx);
            })
            .unwrap();
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.draw(cx).clear();
            assert!(input.read(cx).focus_handle.is_focused(window));
        })
        .unwrap();
    }

    #[gpui::test]
    fn staged_files_land_in_the_draft_they_were_added_to(cx: &mut gpui::TestAppContext) {
        let (dir, handle) = composer_focus_window(cx);
        let bmp = dir.path().join("shot.bmp");
        image::RgbImage::new(1, 1).save(&bmp).unwrap();
        handle
            .update(cx, |composer, _, cx| {
                composer.current_key = "chat-a".into();
                composer.add_paths(vec![bmp, dir.path().join("notes.txt")], cx);

                composer.current_key = "chat-b".into();
                assert!(composer.attachments.is_empty());
            })
            .unwrap();
        cx.run_until_parked();
        handle
            .read_with(cx, |composer, _| {
                let names: Vec<_> = composer.attachments["chat-a"]
                    .iter()
                    .map(|att| att.name.as_str())
                    .collect();
                assert_eq!(names, ["shot.png"]);
                assert!(!composer.attachments.contains_key("chat-b"));
            })
            .unwrap();
    }

    #[gpui::test]
    fn composer_picker_escape_restores_focus_but_click_away_does_not(
        cx: &mut gpui::TestAppContext,
    ) {
        let (_dir, handle) = composer_focus_window(cx);
        let input = handle
            .read_with(cx, |composer, _| composer.input.clone())
            .unwrap();
        for escape in [true, false] {
            handle
                .update(cx, |composer, window, cx| {
                    composer
                        .pickers
                        .update(cx, |pickers, cx| pickers.open_model_menu(window, cx));
                })
                .unwrap();
            cx.update_window(handle.into(), |_, window, cx| {
                window.draw(cx).clear();
                assert!(!input.read(cx).focus_handle.is_focused(window));
            })
            .unwrap();
            if escape {
                cx.simulate_keystrokes(handle.into(), "escape");
            } else {
                cx.update_window(handle.into(), |_, window, cx| {
                    window.dispatch_event(
                        gpui::PlatformInput::MouseDown(MouseDownEvent {
                            button: MouseButton::Left,
                            position: point(px(5.0), window.viewport_size().height - px(1.0)),
                            click_count: 1,
                            ..Default::default()
                        }),
                        cx,
                    );
                })
                .unwrap();
            }
            cx.update_window(handle.into(), |_, window, cx| {
                window.draw(cx).clear();
                assert_eq!(input.read(cx).focus_handle.is_focused(window), escape);
            })
            .unwrap();
        }
    }

    #[gpui::test]
    fn inputs_release_focus_on_click_away(cx: &mut gpui::TestAppContext) {
        struct Inputs(Vec<Entity<ComposerInput>>);
        impl Render for Inputs {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().flex().flex_col().children(
                    self.0
                        .iter()
                        .map(|input| div().w(px(200.0)).child(input.clone())),
                )
            }
        }
        cx.update(|cx| cx.set_global(Theme::dark()));
        let host = cx.add_window(|_, cx| {
            Inputs(vec![
                cx.new(|cx| ComposerInput::new("Composer", cx)),
                cx.new(|cx| ComposerInput::new("URL", cx).with_single_line()),
            ])
        });
        cx.run_until_parked();
        cx.update_window(host.into(), |_, window, cx| window.draw(cx).clear())
            .unwrap();
        let inputs = host.read_with(cx, |host, _| host.0.clone()).unwrap();

        for index in [0, 1, 0] {
            let position =
                inputs[index].read_with(cx, |input, _| input.last_bounds.unwrap().center());
            cx.update_window(host.into(), |_, window, cx| {
                window.dispatch_event(
                    gpui::PlatformInput::MouseDown(MouseDownEvent {
                        button: MouseButton::Left,
                        position,
                        click_count: 1,
                        ..Default::default()
                    }),
                    cx,
                );
                assert!(inputs[index].read(cx).focus_handle.is_focused(window));
                window.dispatch_event(
                    gpui::PlatformInput::MouseUp(MouseUpEvent {
                        button: MouseButton::Left,
                        position,
                        ..Default::default()
                    }),
                    cx,
                );
            })
            .unwrap();
        }
        cx.update_window(host.into(), |_, window, cx| {
            window.dispatch_event(
                gpui::PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position: point(px(400.0), px(300.0)),
                    click_count: 1,
                    ..Default::default()
                }),
                cx,
            );
            assert!(window.focused(cx).is_none());
        })
        .unwrap();
    }

    #[test]
    fn workspace_commands_preserve_native_commands_and_avoid_collisions() {
        let native = invocation_candidates(
            vec![
                SlashCommand {
                    name: "model".into(),
                    description: "Native model command".into(),
                    input_hint: Some("model id".into()),
                },
                SlashCommand {
                    name: "space:model".into(),
                    description: "Plugin command".into(),
                    input_hint: None,
                },
            ],
            vec![],
        );
        let rows = with_workspace_commands(native, true);
        assert_eq!(rows.len(), 11);
        assert!(rows[0].workspace_command.is_none());
        assert_eq!(rows[0].input_hint.as_deref(), Some("model id"));
        assert_eq!(workspace_command_for_text("/model", &rows), None);
        assert_eq!(workspace_command_for_text("/space:model", &rows), None);
        assert_eq!(
            workspace_command_for_text("/space:space:model", &rows),
            Some(WorkspaceCommand::Model)
        );
        assert_eq!(with_workspace_commands(rows, true).len(), 11);
        let draft_rows = with_workspace_commands(vec![], false);
        assert_eq!(draft_rows.len(), 4);
        assert_eq!(workspace_command_for_text("/diff", &draft_rows), None);
        assert_eq!(
            workspace_command_for_text("/model  ", &draft_rows),
            Some(WorkspaceCommand::Model)
        );
        for literal in [
            "    /model",
            "`/model`",
            "```\n/model\n```",
            "please /model",
            "/model extra",
            "/model/path",
        ] {
            assert_eq!(
                workspace_command_for_text(literal, &draft_rows),
                None,
                "{literal:?}"
            );
        }
    }

    #[gpui::test]
    fn workspace_command_submission_is_local_and_preserves_drafts(cx: &mut gpui::TestAppContext) {
        let state = cx.new(|_| AppState::new());
        let composer = cx.new(|cx| Composer::new(state, cx));
        let actions = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let captured = actions.clone();
        let _subscription = cx.update(|cx| {
            cx.subscribe(&composer, move |_, event: &ComposerEvent, _| {
                if let ComposerEvent::WorkspaceCommand(command) = event {
                    captured.borrow_mut().push(*command);
                }
            })
        });
        composer.update(cx, |composer, cx| {
            composer
                .input
                .update(cx, |input, cx| input.set_text("/model", cx));
            composer.update_slash("/model", 6, cx);
            composer.on_submit(cx);
            assert!(composer.input.read(cx).text().is_empty());
            assert!(
                composer.failure.is_none(),
                "must not require an engine or create a run"
            );
        });
        assert_eq!(&*actions.borrow(), &[WorkspaceCommand::Model]);
        composer.update(cx, |composer, cx| {
            composer
                .input
                .update(cx, |input, cx| input.set_text("/model keep this draft", cx));
            composer.update_slash("/model keep this draft", 6, cx);
            composer.accept_slash(cx);
            assert_eq!(composer.input.read(cx).text(), "keep this draft");
            assert!(composer.failure.is_none());
        });
        assert_eq!(actions.borrow().len(), 2);
    }

    #[gpui::test]
    fn inline_slash_completion_distinguishes_actions_from_references(
        cx: &mut gpui::TestAppContext,
    ) {
        let (_dir, handle) = composer_focus_window(cx);
        handle
            .update(cx, |composer, window, cx| {
                let attachment = attachments::stage_png_bytes("draft.png".into(), Vec::new());
                let attachment_id = attachment.id.clone();
                composer
                    .attachments
                    .insert(composer.current_key.clone(), vec![attachment]);
                composer.editing_queued = Some("queued-draft".into());
                for draft in [
                    "café /model keep this",
                    "first\n/model\nlast",
                    "(/model) text",
                ] {
                    let cursor = draft.find("/model").unwrap() + 6;
                    composer
                        .input
                        .update(cx, |input, cx| input.set_text(draft, cx));
                    composer.update_slash(draft, cursor, cx);
                    assert!(composer.slash.token.is_some());
                    composer.accept_slash(cx);
                    let expected = draft.replace("/model ", "").replace("/model", "");
                    assert_eq!(composer.input.read(cx).text(), expected);
                    assert!(composer.failure.is_none());
                    assert_eq!(composer.staged()[0].id, attachment_id);
                    assert_eq!(composer.editing_queued.as_deref(), Some("queued-draft"));
                    composer.input.update(cx, |input, cx| {
                        input.undo(&Undo, window, cx);
                        assert_eq!(input.text(), draft, "action removal is undoable");
                    });
                }
                let skill = space_proto::invocation::Invocation::Skill {
                    name: "review".into(),
                    path: "/repo/SKILL.md".into(),
                    command: None,
                };
                for invocation in [
                    space_proto::invocation::Invocation::Command {
                        name: "review".into(),
                    },
                    skill,
                ] {
                    let draft = "café /rev after";
                    composer
                        .input
                        .update(cx, |input, cx| input.set_text(draft, cx));
                    composer.update_slash(draft, "café /rev".len(), cx);
                    composer.slash_cache.insert(
                        composer.slash.context.clone(),
                        vec![InvocationCandidate {
                            name: "review".into(),
                            description: String::new(),
                            input_hint: None,
                            workspace_command: None,
                            invocation: invocation.clone(),
                        }],
                    );
                    composer.refilter_slash(cx);
                    composer.accept_slash(cx);
                    assert_eq!(
                        composer.input.read(cx).text(),
                        format!(
                            "café {} after",
                            match &invocation {
                                space_proto::invocation::Invocation::Command { .. } =>
                                    "/review".to_string(),
                                _ => invocation.link(),
                            }
                        )
                    );
                    assert!(composer.failure.is_none());
                }
            })
            .unwrap();
    }

    #[gpui::test]
    fn projectless_composer_allows_send_and_enter_submission(cx: &mut gpui::TestAppContext) {
        let state = cx.new(|_| AppState::new());
        let composer = cx.new(|cx| Composer::new(state.clone(), cx));

        composer.update(cx, |composer, cx| assert!(!composer.send_blocked(cx)));
        state.update(cx, |state, cx| state.select_space(None, cx));
        composer.update(cx, |composer, cx| {
            composer.input.update(cx, |input, cx| {
                input.set_text("Hello without a project", cx);
            });
            assert_eq!(composer.button_mode(cx), SendButtonMode::Send);
            assert!(
                !composer.send_blocked(cx),
                "The Send button must be enabled without a project"
            );
            composer.on_submit(cx);

            assert_eq!(composer.failure.as_deref(), Some("Engine not connected"));
            composer.queue_edit_finishing = true;
            assert!(
                composer.send_blocked(cx),
                "Pending edits must still block submission"
            );
        });
    }

    #[gpui::test]
    fn submission_preserves_literal_command_and_skill_indentation(cx: &mut gpui::TestAppContext) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let _guard = runtime.enter();
        let skill = space_proto::invocation::Invocation::Skill {
            name: "review".into(),
            path: "/skills/review/SKILL.md".into(),
            command: None,
        }
        .link();
        for editing_queue in [false, true] {
            for raw in [
                "    /review".to_string(),
                "\t/compact".into(),
                "\u{a0}/review".into(),
                format!("    {skill}"),
                "Keep this hard break  ".into(),
                " \t\n ".into(),
            ] {
                let (out, mut requests) = tokio::sync::mpsc::channel::<String>(64);
                let (_replies, inbound) = tokio::sync::mpsc::channel::<String>(64);
                let state = cx.new(|_| AppState::new());
                state.update(cx, |state, _| {
                    state.set_test_engine(crate::state::EngineHandle::from_test_client(
                        space_rpc::RpcClient::new(out, inbound),
                    ));
                    state.selected_chat = Some("literal-draft".into());
                });
                let composer = cx.new(|cx| Composer::new(state, cx));
                composer.update(cx, |composer, cx| {
                    composer
                        .input
                        .update(cx, |input, cx| input.set_text(&raw, cx));
                    if editing_queue {
                        composer.editing_queued = Some("queued-row".into());
                        composer.queue_edit_lease_id = Some("lease".into());
                        composer.queue_edit_chat_id = Some("literal-draft".into());
                    }
                    composer.on_submit(cx);
                });
                cx.run_until_parked();
                let mut submitted = None;
                let mut discarded = false;
                while let Ok(frame) = requests.try_recv() {
                    let frame: space_rpc::ClientFrame = serde_json::from_str(&frame).unwrap();
                    if frame.method.as_deref() == Some(methods::FINISH_QUEUED_MESSAGE_EDIT) {
                        discarded = frame.params["action"] == "discard";
                        submitted = frame.params["text"].as_str().map(str::to_owned);
                    }
                    if frame.method.as_deref() == Some(methods::QUEUE_COMMAND) {
                        submitted = Some(
                            frame.params["command"]["request"]["prompt"]
                                .as_str()
                                .unwrap()
                                .to_owned(),
                        );
                    }
                }
                if raw.trim().is_empty() {
                    assert!(submitted.is_none(), "whitespace alone must not submit");
                    assert_eq!(discarded, editing_queue);
                } else {
                    let submitted = submitted.expect("submission must reach the engine RPC");
                    assert_eq!(submitted, raw);
                    assert!(space_proto::invocation::leading_command(&submitted).is_none());
                    assert!(space_proto::invocation::invocation_links(&submitted).is_empty());
                }
            }
        }
    }

    #[gpui::test]
    fn enter_on_empty_composer_during_a_live_run_never_interrupts(cx: &mut gpui::TestAppContext) {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _guard = runtime.enter();

        let (out, mut server_in) = tokio::sync::mpsc::channel::<String>(16);
        let (_server_out, inbound) = tokio::sync::mpsc::channel::<String>(16);
        let state = cx.new(|_| AppState::new());
        state.update(cx, |state, _| {
            state.set_test_engine(crate::state::EngineHandle::from_test_client(
                space_rpc::RpcClient::new(out, inbound),
            ));
            state.selected_chat = Some("c".into());

            state.begin_pending_send("c", "m1", chrono::Utc::now());
        });
        let composer = cx.new(|cx| Composer::new(state, cx));
        composer.update(cx, |composer, cx| {
            assert_eq!(composer.button_mode(cx), SendButtonMode::Stop);
            composer.on_submit(cx);

            assert!(!composer.interrupting.contains("c"));
        });

        cx.run_until_parked();
        assert!(server_in.try_recv().is_err());
    }

    #[gpui::test]
    fn interrupt_drops_when_its_run_goes_stale_by_clock_alone(cx: &mut gpui::TestAppContext) {
        use chrono::TimeDelta;
        let now = chrono::DateTime::parse_from_rfc3339("2026-07-19T12:00:00Z")
            .unwrap()
            .to_utc();
        let clock = crate::state::TestClock::start(now);
        let updated = now - TimeDelta::seconds(10);
        let state = cx.new(|cx| {
            let mut state = AppState::new();
            state.sessions = vec![space_proto::Session {
                last_completed_turn: None,
                chat_id: "c".into(),
                device_id: "remote".into(),
                status: space_proto::SessionStatus::Working,
                started_at: Some(updated),
                updated_at: updated,
                last_turn_outcome: None,
                terminal_activity: None,
                running_subagents: 0,
                background_tasks: Vec::new(),
            }];
            state.selected_chat = Some("c".into());
            state.watch_clock_transitions(cx);
            state
        });
        let composer = cx.new(|cx| Composer::new(state, cx));
        composer.update(cx, |composer, _| {
            assert!(begin_interrupt(&mut composer.interrupting, "c"));
        });
        let cutoff = updated + TimeDelta::milliseconds(crate::state::SESSION_STALE_MS + 1);
        let before = cutoff - TimeDelta::milliseconds(1);
        clock.set(before);
        cx.executor()
            .advance_clock((before - now).to_std().unwrap());
        assert!(composer.read_with(cx, |composer, _| composer.is_interrupting("c")));
        clock.set(cutoff);
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(1));
        assert!(!composer.read_with(cx, |composer, _| composer.is_interrupting("c")));
    }

    #[gpui::test]
    fn inline_reference_text_preserves_selection_and_ime(cx: &mut gpui::TestAppContext) {
        let (_dir, handle) = composer_focus_window(cx);
        let raw = format!(
            "{} {} {}",
            local_file_link("src/main.rs", false),
            space_proto::invocation::Invocation::Skill {
                command: None,
                name: "review".into(),
                path: "/repo/SKILL.md".into(),
            }
            .link(),
            space_proto::invocation::Invocation::Command {
                name: "help".into()
            }
            .link(),
        );
        let input = handle
            .read_with(cx, |composer, _| composer.input.clone())
            .unwrap();
        input.update(cx, |input, cx| input.set_text(&raw, cx));
        cx.update_window(handle.into(), |_, window, cx| window.draw(cx).clear())
            .unwrap();
        input.update(cx, |input, _| {
            assert_eq!(input.projection.mentions.len(), 3);
            for (mention, display) in &input.projection.mentions {
                let label = &input.projection.display[display.clone()];
                let _ = mention;
                assert!(label.starts_with(&format!("{MENTION_SIDE_PAD}{CHIP_ICON_SLOT}")));
                assert!(label.ends_with(CHIP_TRAILING_PAD));
                let shell = input.bounds_for_display_range(display.clone());
                assert_eq!(shell.len(), 1);
                assert!(shell[0].size.width > px(0.0));
                let start = display.start + MENTION_SIDE_PAD.len();
                assert_eq!(input.projection.display_to_raw(start), mention.range.start);
                assert_eq!(
                    input
                        .projection
                        .normalize_range(mention.range.start + 1..mention.range.end - 1),
                    mention.range,
                );
            }
            let display = input.projection.display.clone();
            input.marked_range = Some(raw.len()..raw.len());
            input.refresh_projection();
            assert_eq!(
                input.projection.display, display,
                "IME must retain reference text"
            );
            assert_eq!(input.text(), raw);
        });
    }

    #[gpui::test]
    fn inline_chips_wrap_as_units(cx: &mut gpui::TestAppContext) {
        let (_dir, handle) = composer_focus_window(cx);
        handle.update(cx, |composer, window, cx| {
            let file = local_file_link("src/composer.rs", false);
            let skill = space_proto::invocation::Invocation::Skill { name: "review-changes".into(), path: "/repo/SKILL.md".into(), command: None }.link();
            let raw = format!("Review {file} with {skill} and enough trailing prose to need more than one additional row of wrapping.");
            composer.input.update(cx, |input, cx| {
                input.set_text(&raw, cx);
                for width in [240., 300., 360.] {
                    input.layout_text(px(width), &window.text_style(), window, cx);
                    for (_, display) in &input.projection.mentions {
                        assert_eq!(input.bounds_for_display_range(display.clone()).len(), 1, "chip split at {width}");

                    }
                }
                assert_eq!(input.text(), raw);
            });
        }).unwrap();
    }

    #[gpui::test]
    fn crlf_navigation_deletion_and_newlines_keep_the_pair_intact(cx: &mut gpui::TestAppContext) {
        with_composer_input(cx, |input, window, cx| {
            for (first, continued) in [
                ("plain café", ""),
                ("- item", "- "),
                ("- [x] item", "- [ ] "),
            ] {
                let raw = format!("{first}\r\nnext");
                input.set_text(&raw, cx);
                input.move_to(0, cx);
                input.end(&End, window, cx);
                assert_eq!(input.cursor_offset(), first.len());
                input.layout_text(px(600.0), &window.text_style(), window, cx);
                assert_eq!(
                    input.caret_for_point(point(px(590.0), px(1.0))).0,
                    first.len()
                );
                assert_eq!(
                    input.selection_unit(PressIntent::Line, 0),
                    0..first.len() + 2
                );
                input.move_to(0, cx);
                input.select_end(&SelectEnd, window, cx);
                assert_eq!(input.selected_range, 0..first.len());
                input.move_to(0, cx);
                input.end(&End, window, cx);
                input.backspace(&Backspace, window, cx);
                let previous = first.grapheme_indices(true).last().unwrap().0;
                assert_eq!(input.text(), format!("{}\r\nnext", &first[..previous]));
                input.undo(&Undo, window, cx);
                input.move_to(first.len(), cx);
                input.delete(&Delete, window, cx);
                assert_eq!(input.text(), format!("{first}next"));
                input.undo(&Undo, window, cx);
                input.move_to(first.len() + 2, cx);
                input.backspace(&Backspace, window, cx);
                assert_eq!(input.text(), format!("{first}next"));
                input.undo(&Undo, window, cx);
                input.move_to(0, cx);
                input.end(&End, window, cx);
                input.newline(&Newline, window, cx);
                assert_eq!(input.text(), format!("{first}\r\n{continued}\r\nnext"));
                input.undo(&Undo, window, cx);
                input.move_to(2, cx);
                input.delete_to_line_end(&DeleteToLineEnd, window, cx);
                assert_eq!(input.text(), format!("{}\r\nnext", &first[..2]));
                input.undo(&Undo, window, cx);
                assert_eq!(input.text(), raw);
            }
            input.set_text("\r\nnext", cx);
            input.move_to(0, cx);
            input.end(&End, window, cx);
            assert_eq!(input.cursor_offset(), 0);
            input.backspace(&Backspace, window, cx);
            assert_eq!(input.text(), "\r\nnext");
            input.delete(&Delete, window, cx);
            assert_eq!(input.text(), "next");
        });
    }

    #[gpui::test]
    fn soft_wrap_carets_preserve_pointer_keyboard_and_ime_affinity(cx: &mut gpui::TestAppContext) {
        let (_dir, handle) = composer_focus_window(cx);
        handle.update(cx, |composer, window, cx| {
            composer.input.update(cx, |input, cx| {
                input.set_text("Café and emoji 🦀 wrap across several visual rows with enough text to keep moving downward.", cx);
                input.layout_text(px(140.0), &window.text_style(), window, cx);
                let line = &input.last_lines[0];
                assert!(line.wrap_boundaries().len() >= 2);
                let boundary = line.wrap_boundaries()[0];
                let offset = line.runs()[boundary.run_ix].glyphs[boundary.glyph_ix].index;
                let upstream = input.point_for_display_index_with_affinity(offset, CaretAffinity::Upstream).unwrap();
                let downstream = input.point_for_display_index(offset).unwrap();
                assert_eq!(upstream.y, px(0.0));
                assert_eq!(downstream, point(px(0.0), input.line_height));
                assert!(upstream.x > downstream.x);
                let raw_offset = input.projection.display_to_raw(offset);
                assert_eq!(input.caret_for_point(upstream + point(px(20.0), px(1.0))), (raw_offset, CaretAffinity::Upstream));
                assert_eq!(input.caret_for_point(downstream + point(px(0.0), px(1.0))), (raw_offset, CaretAffinity::Downstream));
                let bounds = Bounds::new(point(px(10.0), px(20.0)), size(px(140.0), px(200.0)));
                input.last_bounds = Some(bounds);
                for (local, affinity) in [(upstream, CaretAffinity::Upstream), (downstream, CaretAffinity::Downstream)] {
                    input.on_mouse_down(&MouseDownEvent {
                        button: MouseButton::Left,
                        position: bounds.origin + local + point(px(0.0), px(1.0)),
                        click_count: 1,
                        ..Default::default()
                    }, window, cx);
                    assert_eq!(input.cursor_offset(), raw_offset);
                    assert_eq!(input.caret_affinity, affinity);
                    assert_eq!(input.cursor_point(), Some(local));
                    let utf16 = input.offset_to_utf16(raw_offset);
                    let ime = input.bounds_for_range(utf16..utf16, bounds, window, cx).unwrap();
                    assert_eq!(ime.origin, bounds.origin + local);
                    input.replace_text_in_range(None, "x", window, cx);
                    input.undo(&Undo, window, cx);
                    input.layout_text(px(140.0), &window.text_style(), window, cx);
                    assert_eq!(input.cursor_offset(), raw_offset);
                    assert_eq!(input.caret_affinity, affinity);
                    assert_eq!(input.cursor_point(), Some(local));
                }
                input.move_to(0, cx);
                input.down(&Down, window, cx);
                assert_eq!(input.cursor_point(), Some(downstream));
                input.down(&Down, window, cx);
                assert_eq!(input.cursor_point().unwrap().y, input.line_height * 2);
                input.up(&Up, window, cx);
                assert_eq!(input.cursor_point(), Some(downstream));
                input.up(&Up, window, cx);
                assert_eq!(input.cursor_offset(), 0);
                input.select_down(&SelectDown, window, cx);
                assert_eq!(input.selected_range, 0..raw_offset);
                assert_eq!(input.cursor_point(), Some(downstream));
                input.select_up(&SelectUp, window, cx);
                assert_eq!(input.selected_range, 0..0);
            });
        }).unwrap();
    }

    #[gpui::test]
    fn vertical_navigation_retains_column_across_short_and_wrapped_rows(
        cx: &mut gpui::TestAppContext,
    ) {
        with_composer_input(cx, |input, window, cx| {
            let long = "abcdefghijklmnopqrstuvwx";
            let raw = format!("{long}\nx\n{long}");
            let last_start = long.len() + 3;
            for width in [1000.0, 140.0] {
                input.set_text(&raw, cx);
                input.layout_text(px(width), &window.text_style(), window, cx);
                input.move_to(7, cx);
                let start = input.cursor_point().unwrap();
                let target = input.point_for_index(last_start + 7).unwrap();
                let rows =
                    (f32::from(target.y - start.y) / f32::from(input.line_height)).round() as usize;
                assert!(rows >= 2);
                for _ in 0..rows {
                    input.down(&Down, window, cx);
                }
                assert_eq!(
                    input.cursor_offset(),
                    last_start + 7,
                    "column lost at width {width}"
                );
                assert_eq!(input.preferred_column, Some(start.x));
                for _ in 0..rows {
                    input.up(&Up, window, cx);
                }
                assert_eq!(input.cursor_offset(), 7);
                for _ in 0..rows {
                    input.select_down(&SelectDown, window, cx);
                }
                assert_eq!(input.selected_range, 7..last_start + 7);
                for _ in 0..rows {
                    input.select_up(&SelectUp, window, cx);
                }
                assert_eq!(input.selected_range, 7..7);
                input.right(&Right, window, cx);
                assert_eq!(input.preferred_column, None);
                input.down(&Down, window, cx);
                assert!(input.preferred_column.is_some());
                input.replace_text_in_range(None, "é", window, cx);
                assert_eq!(input.preferred_column, None);
                input.undo(&Undo, window, cx);
                assert_eq!(input.text(), raw);
            }
        });
    }

    #[gpui::test]
    fn wrapped_rich_lines_keep_caret_and_range_geometry_aligned(cx: &mut gpui::TestAppContext) {
        let (_dir, handle) = composer_focus_window(cx);
        handle.update(cx, |composer, window, cx| {
            composer.input.update(cx, |input, cx| {
                let file = local_file_link("src/composer.rs", false);
                let raw = format!("- First **bold** item with café and enough words to wrap over several visual rows\n- Second item with {file} and more trailing content to wrap\n\nDone");
                input.set_text(&raw, cx);
                input.layout_text(px(190.0), &window.text_style(), window, cx);
                let mut y_offset = px(0.0);
                let mut checked = 0;
                for (line_ix, line) in input.last_lines.iter().enumerate() {
                    let line_start = input.line_starts[line_ix];
                    for (row, boundary) in line.wrap_boundaries().iter().enumerate() {
                        let local_offset = line.runs()[boundary.run_ix].glyphs[boundary.glyph_ix].index;
                        let display_offset = line_start + local_offset;
                        let raw_offset = input.projection.display_to_raw(display_offset);
                        let downstream = input.point_for_display_index(display_offset).unwrap();
                        assert_eq!(downstream.y, y_offset + input.line_height * (row + 1));
                        assert_eq!(downstream.x, input.line_indents[line_ix]);
                        assert_eq!(input.caret_for_point(downstream + point(px(0.0), px(1.0))), (raw_offset, CaretAffinity::Downstream));
                        let upstream = input.point_for_display_index_with_affinity(display_offset, CaretAffinity::Upstream).unwrap();
                        assert_eq!(upstream.y + input.line_height, downstream.y);
                        assert_eq!(input.caret_for_point(upstream + point(px(20.0), px(1.0))), (raw_offset, CaretAffinity::Upstream));
                        let end = line_start + line.text[local_offset..].char_indices().nth(1).map_or(line.len(), |(offset, _)| local_offset + offset);
                        let boxes = input.bounds_for_display_range(display_offset..end);
                        assert!(!boxes.is_empty());
                        assert_eq!(boxes[0].origin, downstream);
                        checked += 1;
                    }
                    y_offset += line.size(input.line_height).height;
                }
                assert!(checked >= 3);
                assert_eq!(input.text(), raw);
            });
        }).unwrap();
    }

    #[test]
    fn hidden_markdown_hit_testing_targets_visible_text() {
        let raw = "***café***\nactive";
        let projection = TextProjection::rich(raw, Some(12..raw.len()), None);
        assert_eq!(projection.display_to_raw(0), 3);
        assert_eq!(
            &raw[projection.display_to_raw(0)..projection.display_to_raw(1)],
            "c"
        );
        for (display, _) in projection.display.char_indices() {
            assert!(raw.is_char_boundary(projection.display_to_raw(display)));
        }
    }

    #[test]
    fn long_chip_labels_keep_graphemes_and_full_source_identity() {
        let label = "ä".repeat(48) + ".rs";
        let shown = compact_chip_label(&label);
        assert_eq!(shown.graphemes(true).count(), 31);
        assert!(shown.ends_with(".rs"));
        let raw = local_file_link(&format!("src/{label}"), false);
        let projected = TextProjection::rich(&raw, Some(0..raw.len()), None);
        assert_eq!(projected.mentions[0].0.range, 0..raw.len());
        assert!(projected.mentions[0].0.path.ends_with(&label));
        assert!(projected.display.contains('…'));
        assert_eq!(projected.normalize_range(1..raw.len() - 1), 0..raw.len());
    }

    #[test]
    fn chip_labels_stay_compact_for_repeats_and_distinct_after_truncation() {
        let path = "src/components/field.rs";
        let raw = format!(
            "{} {}",
            local_file_link(path, false),
            local_file_link(path, false)
        );
        assert_eq!(
            mention_display_labels(&file_mention_links(&raw)),
            ["field.rs", "field.rs"]
        );
        let left = format!("{}alpha{}", "x".repeat(20), "tail".repeat(8));
        let right = format!("{}bravo{}", "x".repeat(20), "tail".repeat(8));
        assert_eq!(compact_chip_label(&left), compact_chip_label(&right));
        let shown = compact_chip_labels(&[left.clone(), right, left]);
        assert_ne!(shown[0], shown[1]);
        assert_eq!(shown[0], shown[2]);
    }

    #[test]
    fn pasted_references_only_recognize_complete_prose_tokens() {
        let text = "Use @README.md, ($framer) and /review. café@example.com $12.50 /usr/bin x/review `@code.rs` \\@escaped.rs [@label](url) https://host/@remote";
        let tokens = pasted_reference_tokens(text, 0..text.len());
        assert_eq!(
            tokens
                .iter()
                .map(|(prefix, token)| (*prefix, token.query.as_str()))
                .collect::<Vec<_>>(),
            vec![('@', "README.md"), ('$', "framer"), ('/', "review")]
        );
        for text in [
            "```\n@README.md\n```",
            "    @README.md",
            "<user@example.com>",
            "$HOME/bin",
            "[x](https://host/@file)",
        ] {
            assert!(
                pasted_reference_tokens(text, 0..text.len()).is_empty(),
                "{text}"
            );
        }
        let text = "prefix@README.md suffix";
        assert!(pasted_reference_tokens(text, 6..15).is_empty());
        let text = "@README.md";
        assert!(
            pasted_reference_tokens(text, 0..5).is_empty(),
            "partial pasted token"
        );

        let text = format!("```\n{}\n```\n$review", "@example ".repeat(4_000));
        assert!(pasted_reference_tokens(&text, 0..text.len()).is_empty());
    }

    #[gpui::test]
    fn unsaved_side_chat_is_created_by_its_first_send(cx: &mut gpui::TestAppContext) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let _guard = runtime.enter();
        let directory = tempfile::tempdir().unwrap();
        cx.update(|cx| crate::settings::init(Default::default(), directory.path(), cx));
        let (out, mut requests) = tokio::sync::mpsc::channel::<String>(256);
        let (replies, inbound) = tokio::sync::mpsc::channel::<String>(256);
        let parent = cx.new(|_| AppState::new());
        parent.update(cx, |state, _| {
            state.data_dir = Some(directory.path().to_path_buf());
            state.chats = vec![
                serde_json::from_value(serde_json::json!({
                    "id": "main", "deviceId": "local", "cwd": "/tmp/main",
                    "archived": false, "createdAt": chrono::Utc::now(),
                    "config": { "harness": "codex", "sandbox": "workspace-write" },
                }))
                .unwrap(),
            ];
            state.set_test_engine(crate::state::EngineHandle::from_test_client(
                space_rpc::RpcClient::new(out, inbound),
            ));
        });
        let chat: space_proto::Chat = serde_json::from_value(serde_json::json!({
            "id": "side", "parentChatId": "main", "deviceId": "local", "cwd": "/tmp/main",
            "archived": false, "createdAt": chrono::Utc::now(),
            "config": { "harness": "codex", "model": "child-model", "reasoning": "low",
                "sandbox": "workspace-write" },
        }))
        .unwrap();
        let side = cx.new(|cx| AppState::side_chat_state(&parent, chat, true, cx));
        let mut drain = || {
            let mut frames = Vec::new();
            while let Ok(frame) = requests.try_recv() {
                frames.push(serde_json::from_str::<space_rpc::ClientFrame>(&frame).unwrap());
            }
            frames
        };
        let touches_side = |frame: &space_rpc::ClientFrame| frame.params["chatId"] == "side";
        cx.run_until_parked();
        assert!(!drain().iter().any(touches_side));

        let composer = cx.new(|cx| Composer::new(side.clone(), cx));

        let inherited = side
            .read_with(cx, |state, _| {
                state.selected_chat_row().and_then(|c| c.config.clone())
            })
            .unwrap();
        for harness in [HarnessId::ClaudeCode, HarnessId::Codex] {
            side.update(cx, |state, cx| {
                let mut config = inherited.clone();
                config.harness = harness;
                state.apply_chat_config("side", config);
                cx.notify();
            });
            cx.run_until_parked();
            for trigger in ["/", "$", "@"] {
                if trigger == "$" && harness != HarnessId::Codex {
                    continue;
                }
                composer.update(cx, |composer, cx| {
                    composer
                        .input
                        .update(cx, |input, cx| input.set_text(trigger, cx));
                });
                cx.run_until_parked();
                cx.executor().advance_clock(Duration::from_millis(100));
                cx.run_until_parked();
                let mut discovery = Vec::new();
                for frame in drain() {
                    assert_ne!(frame.method.as_deref(), Some(methods::MUTATE));
                    assert!(
                        !touches_side(&frame),
                        "unsaved chat must not be queried: {frame:?}"
                    );
                    let value = match frame.method.as_deref() {
                        Some(methods::LIST_COMMANDS) => serde_json::json!([
                            { "name": "compact", "description": "Compact" }
                        ]),
                        Some(methods::LIST_SKILLS) => serde_json::json!([
                            { "name": "review", "path": "/skills/SKILL.md",
                              "description": "Review", "enabled": true }
                        ]),
                        Some(methods::SEARCH_FILES) => serde_json::json!([
                            { "path": "README.md", "isDir": false }
                        ]),
                        _ => continue,
                    };
                    assert_eq!(frame.params["chatId"], "main");
                    assert_eq!(frame.params["cwd"], "/tmp/main");
                    if frame.method.as_deref() != Some(methods::SEARCH_FILES) {
                        assert_eq!(frame.params["harness"], serde_json::json!(harness));
                    }
                    discovery.push(frame.method.clone().unwrap());
                    replies
                        .try_send(
                            serde_json::to_string(&space_rpc::ServerFrame {
                                id: frame.id,
                                ok: Some(value),
                                ..Default::default()
                            })
                            .unwrap(),
                        )
                        .unwrap();
                }
                let expected = match trigger {
                    "/" => vec![methods::LIST_COMMANDS, methods::LIST_SKILLS],
                    "$" => vec![methods::LIST_SKILLS],
                    _ => vec![methods::SEARCH_FILES],
                };
                discovery.sort();
                assert_eq!(discovery, expected);
                runtime.block_on(async { tokio::task::yield_now().await });
                cx.run_until_parked();
                composer.read_with(cx, |composer, _| {
                    if trigger == "@" {
                        assert!(!composer.mention.loading);
                        assert!(composer.mention.error.is_none());
                        assert_eq!(composer.mention.results[0].path, "README.md");
                    } else {
                        assert!(!composer.slash.loading);
                        assert!(composer.slash.error.is_none());
                        let expected = if trigger == "$" { "review" } else { "compact" };
                        assert!(
                            composer.slash_cache[&composer.slash.context]
                                .iter()
                                .any(|row| row.name == expected)
                        );
                    }
                });
                assert!(side.read_with(cx, |state, _| state.side_chat_unsaved()));
                assert_eq!(parent.read_with(cx, |state, _| state.chats.len()), 1);
            }
        }
        composer.update(cx, |composer, cx| {
            composer
                .input
                .update(cx, |input, cx| input.set_text("hello", cx));
            composer.on_submit(cx);
        });
        cx.run_until_parked();
        let sent: Vec<_> = drain().into_iter().filter(touches_side).collect();
        let [create] = sent.as_slice() else {
            panic!("expected only createChat, got {sent:?}");
        };
        assert_eq!(create.method.as_deref(), Some(methods::MUTATE));
        assert_eq!(create.params["op"], "createChat");
        assert_eq!(create.params["parentChatId"], "main");
        assert_eq!(create.params["cwd"], "/tmp/main");
        assert_eq!(create.params["config"]["harness"], "codex");
        assert_eq!(create.params["config"]["model"], "child-model");
        replies
            .try_send(
                serde_json::to_string(&space_rpc::ServerFrame {
                    id: create.id,
                    ok: Some(serde_json::json!({})),
                    ..Default::default()
                })
                .unwrap(),
            )
            .unwrap();
        runtime.block_on(async { tokio::task::yield_now().await });
        cx.run_until_parked();
        let after: Vec<_> = drain().into_iter().filter(touches_side).collect();
        let called = |method: &str| after.iter().any(|f| f.method.as_deref() == Some(method));
        assert!(called(methods::WATCH_DOC_MESSAGES), "{after:?}");
        assert!(called(methods::QUEUE_COMMAND), "{after:?}");
        let run = after
            .iter()
            .find(|f| f.method.as_deref() == Some(methods::QUEUE_COMMAND))
            .unwrap();
        let request = &run.params["command"]["request"];
        for field in ["harness", "model", "reasoning", "modelOptions"] {
            assert_eq!(request[field], create.params["config"][field], "{field}");
        }
        assert_eq!(request["cwd"], "/tmp/main");
        assert_eq!(request["resume"], serde_json::Value::Null);
        assert!(!after.iter().any(|f| f.params["op"] == "createChat"));
        assert!(!side.read_with(cx, |state, _| state.side_chat_unsaved()));
        composer.update(cx, |composer, cx| {
            assert_eq!(
                composer.file_search_params("src", cx).unwrap()["chatId"],
                "side"
            );
            assert_eq!(composer.catalog_params(cx)["chatId"], "side");
            composer
                .input
                .update(cx, |input, cx| input.set_text("/", cx));
        });
        cx.run_until_parked();
        let catalogs: Vec<_> = drain()
            .into_iter()
            .filter(|frame| {
                matches!(
                    frame.method.as_deref(),
                    Some(methods::LIST_COMMANDS | methods::LIST_SKILLS)
                )
            })
            .collect();
        assert_eq!(catalogs.len(), 2);
        assert!(catalogs.iter().all(touches_side));
    }

    #[gpui::test]
    fn pasted_reference_resolution_is_one_undo_step_and_rejects_stale_results(
        cx: &mut gpui::TestAppContext,
    ) {
        with_composer_input(cx, |input, window, cx| {
            input.set_text("Before ", cx);
            cx.write_to_clipboard(ClipboardItem::new_string("@README.md".into()));
            input.paste(&Paste, window, cx);
            let original = input.text().to_owned();
            let revision = input.edit_revision;
            input.layout_text(px(400.0), &window.text_style(), window, cx);
            assert_eq!(
                input.edit_revision, revision,
                "layout must not invalidate discovery"
            );
            let replacement = vec![(7..original.len(), local_file_link("README.md", false))];
            input.apply_pasted_references(
                &original,
                original.len(),
                revision,
                replacement.clone(),
                cx,
            );
            assert_eq!(input.projection.mentions.len(), 1);
            let canonical = input.text().to_owned();
            input.undo(&Undo, window, cx);
            assert_eq!(input.text(), "Before ");
            input.redo(&Redo, window, cx);
            assert_eq!(input.text(), canonical);
            input.set_text(&original, cx);
            input.apply_pasted_references(&original, original.len(), revision, replacement, cx);
            assert_eq!(
                input.text(),
                original,
                "stale discovery cannot change a restored draft"
            );
        });
    }

    #[gpui::test]
    fn message_composer_still_copies_transcript_selection(cx: &mut gpui::TestAppContext) {
        let _selection = crate::markdown::selection::test_state_lock();
        with_composer_input(cx, |input, window, cx| {
            let key = "message-composer-copy-test";
            let text = "Selected transcript text";
            input.set_text("Unselected draft", cx);
            assert_eq!(input.key_context, MESSAGE_COMPOSER_CONTEXT);
            assert!(input.selected_range.is_empty());
            crate::markdown::selection::begin_with_span(key, text, 0..text.len());
            crate::markdown::selection::end_active_drag();
            input.copy(&Copy, window, cx);
            let copied = cx.read_from_clipboard().and_then(|item| item.text());

            cx.write_to_clipboard(ClipboardItem::new_string(String::new()));
            input.set_key_context(message_input_context(true), cx);
            input.copy(&Copy, window, cx);
            let copied_in_wizard = cx.read_from_clipboard().and_then(|item| item.text());
            input.set_key_context(MESSAGE_COMPOSER_CONTEXT, cx);
            crate::markdown::selection::clear_if_owner(key);
            assert_eq!(copied.as_deref(), Some(text));
            assert_eq!(copied_in_wizard.as_deref(), Some(text));
        });
    }

    #[gpui::test]
    fn clipboard_is_readable_outside_space_and_lossless_inside(cx: &mut gpui::TestAppContext) {
        with_composer_input(cx, |input, window, cx| {
            let raw = format!(
                "**Check** {} with {}",
                local_file_link("src/café.rs", false),
                space_proto::invocation::Invocation::Skill {
                    name: "review".into(),
                    path: "/repo/SKILL.md".into(),
                    command: None
                }
                .link()
            );
            input.set_text(&raw, cx);
            input.select_all(&SelectAll, window, cx);
            input.copy(&Copy, window, cx);
            let copied = cx.read_from_clipboard().unwrap().text().unwrap();
            assert_eq!(
                copied,
                "**Check** [café.rs](src/caf%C3%A9.rs) with [$review](/repo/SKILL.md)"
            );
            input.set_text("", cx);
            input.paste(&Paste, window, cx);
            assert_eq!(input.text(), raw);
            assert_eq!(input.projection.mentions.len(), 2);
            input.set_text("x", cx);
            cx.write_to_clipboard(ClipboardItem::new_string("a".into()));
            input.paste(&Paste, window, cx);
            input.replace_text_in_range(None, "b", window, cx);
            input.undo(&Undo, window, cx);
            assert_eq!(input.text(), "xa");
            input.undo(&Undo, window, cx);
            assert_eq!(input.text(), "x");
        });
    }

    #[gpui::test]
    fn dense_rich_draft_keeps_offsets_and_reuses_unchanged_layout(cx: &mut gpui::TestAppContext) {
        with_composer_input(cx, |input, window, cx| {
            let raw = "- **café** _text_\n".repeat(1000) + "active";
            input.set_text(&raw, cx);
            input.layout_text(px(320.), &window.text_style(), window, cx);
            assert!(input.projection.display.starts_with("• café text\n"));
            assert_eq!(input.last_lines.len(), 1001);
            let mut previous = 0;
            for (offset, _) in raw.char_indices() {
                let display = input.projection.raw_to_display(offset);
                assert!(display >= previous && display <= input.projection.display.len());
                assert!(input.projection.display.is_char_boundary(display));
                previous = display;
            }
            for (offset, _) in input.projection.display.char_indices() {
                assert!(raw.is_char_boundary(input.projection.display_to_raw(offset)));
            }
            let rebuilt = input.layout_rebuilds;
            input.layout_text(px(320.), &window.text_style(), window, cx);
            assert_eq!(input.layout_rebuilds, rebuilt);
        });
    }

    #[gpui::test]
    fn rich_edit_state_is_current_before_the_next_layout(cx: &mut gpui::TestAppContext) {
        with_composer_input(cx, |input, window, cx| {
            let draft = "**first**\n_second_\nlast";
            input.set_text(draft, cx);
            assert_eq!(input.projection.display, "first\nsecond\nlast");
            input.replace_text_in_range(None, "\n**next**", window, cx);
            assert_eq!(input.projection.display, "first\nsecond\nlast\n**next**");
            input.undo(&Undo, window, cx);
            assert_eq!(input.projection.display, "first\nsecond\nlast");
            input.redo(&Redo, window, cx);
            assert_eq!(input.projection.display, "first\nsecond\nlast\n**next**");
        });
    }

    #[gpui::test]
    fn ime_uses_replacement_relative_utf16_and_restores_markdown_on_unmark(
        cx: &mut gpui::TestAppContext,
    ) {
        with_composer_input(cx, |input, window, cx| {
            let before = "**bold**\n😀x";
            input.set_text(before, cx);
            let start = before.len() - 1;
            input.selected_range = start..before.len();
            input.selection_reversed = true;
            input.replace_and_mark_text_in_range(None, "あいう", Some(1..2), window, cx);
            assert_eq!(input.selected_range, start + 3..start + 6);
            assert!(!input.selection_reversed);
            assert_eq!(&input.text()[input.selected_range.clone()], "い");
            assert!(
                input.projection.display.starts_with("bold\n"),
                "composition must not reveal unrelated syntax"
            );
            input.layout_text(px(320.), &window.text_style(), window, cx);
            assert!(!input.needs_measure);
            input.unmark_text(window, cx);
            assert!(input.needs_measure);
            assert!(input.projection.display.starts_with("bold\n"));
            input.undo(&Undo, window, cx);
            assert_eq!(input.text(), before);
            assert_eq!(input.selected_range, start..before.len());
            assert!(input.selection_reversed);
        });
    }

    #[gpui::test]
    fn bulk_edits_and_following_typing_are_separate_undo_steps(cx: &mut gpui::TestAppContext) {
        with_composer_input(cx, |input, window, cx| {
            input.set_text("", cx);
            input.replace_text_in_range(None, "paste", window, cx);
            input.replace_text_in_range(None, "d", window, cx);
            input.undo(&Undo, window, cx);
            assert_eq!(input.text(), "paste");
            input.undo(&Undo, window, cx);
            assert_eq!(input.text(), "");
            input.set_text("@a", cx);
            input.replace_mention(0..2, "src/a.rs", false, cx);
            let chip = input.text().to_owned();
            input.replace_text_in_range(None, "x", window, cx);
            input.undo(&Undo, window, cx);
            assert_eq!(input.text(), chip);
        });
    }

    #[gpui::test]
    fn inserting_references_preserves_surrounding_markdown_and_punctuation(
        cx: &mut gpui::TestAppContext,
    ) {
        with_composer_input(cx, |input, window, cx| {
            for raw in [
                "**see @src**",
                "_see @src_",
                "~~see @src~~",
                "See (@src)",
                "- @src\r\nnext",
            ] {
                let start = raw.find("@src").unwrap();
                let token = mention_token(raw, start + 4).unwrap();
                input.set_text(raw, cx);
                let file = local_file_link("src/main.rs", false);
                input.replace_mention(token.range, "src/main.rs", false, cx);
                assert_eq!(input.text(), raw.replacen("@src", &file, 1));
                assert_eq!(input.projection.mentions.len(), 1);
                input.undo(&Undo, window, cx);
                assert_eq!(input.text(), raw);
                let source = raw.replace("@src", "$review");
                input.set_text(&source, cx);
                let skill = space_proto::invocation::Invocation::Skill {
                    name: "review".into(),
                    path: "/repo/SKILL.md".into(),
                    command: None,
                }
                .link();
                let token = invocation_token(&source, start + 7, '$').unwrap();
                input.replace_plain_token(token.range, &skill, cx);
                assert_eq!(input.text(), source.replacen("$review", &skill, 1));
                assert_eq!(input.projection.mentions.len(), 1);
            }
            input.set_text("**selected**", cx);
            input.selected_range = 2..10;
            for outside in ["/tmp/file.rs", "../file.rs"] {
                assert!(!input.insert_dropped_mention(outside, false, cx));
            }
            assert!(input.insert_dropped_mention("src/main.rs", false, cx));
            assert_eq!(
                input.text(),
                format!("**{}**", local_file_link("src/main.rs", false))
            );
            assert!(
                composer_markdown::faces(input.text())
                    .iter()
                    .any(|(_, face)| *face == composer_markdown::Face::Bold)
            );
        });
    }

    fn button_annotation() -> space_proto::annotation::BrowserAnnotation {
        space_proto::annotation::BrowserAnnotation {
            index: 1,
            element: "button.cta".into(),
            html: "<button class=\"cta\">Go</button>".into(),
            ..Default::default()
        }
    }

    #[test]
    fn annotation_tokens_project_to_annotate_chips_in_drafts_and_sent_messages() {
        let raw = format!("Fix {} now", button_annotation().link());
        let projection = TextProjection::new(&raw);
        assert_eq!(projection.mentions.len(), 1);
        let (link, display) = &projection.mentions[0];
        assert!(link.annotation.is_some());
        assert_eq!(link.kind, ChipKind::Annotation);
        assert!(matches!(
            chip_icon(link.kind, &link.path, crate::theme::Appearance::Dark),
            ChipIcon::Glyph(crate::icons::CURSOR)
        ));
        assert!(projection.display[display.clone()].contains("Annotation\u{a0}1"));
        let (text, spans) = sent_mention_display(&raw).unwrap();
        assert!(text.starts_with("Fix ") && text.ends_with(" now"));
        assert_eq!(spans[0].kind, ChipKind::Annotation);
        assert!(!text.contains(space_proto::annotation::ANNOTATION_SCHEME));
    }

    #[gpui::test]
    fn inserted_annotations_number_after_existing_ones_and_undo_as_one_step(
        cx: &mut gpui::TestAppContext,
    ) {
        let input = cx.new(|cx| ComposerInput::new("Draft", cx));
        input.update(cx, |input, cx| {
            input.set_text("Tighten", cx);
            input.selected_range = 7..7;
            assert_eq!(input.insert_annotation(button_annotation(), cx), Some(1));
            assert_eq!(input.insert_annotation(button_annotation(), cx), Some(2));
            let indices: Vec<u32> = space_proto::annotation::annotation_links(input.text())
                .into_iter()
                .map(|(_, annotation)| annotation.index)
                .collect();
            assert_eq!(indices, [1, 2]);
            assert!(input.text().starts_with("Tighten [Annotation 1]("));
            assert_eq!(input.selected_range.start, input.text().len());
            let previous = input.undo_stack.pop().unwrap();
            input.restore(previous, cx);
            assert_eq!(
                space_proto::annotation::annotation_links(input.text()).len(),
                1
            );
            input.read_only = true;
            assert!(input.insert_annotation(button_annotation(), cx).is_none());
        });
    }

    #[gpui::test]
    fn completion_rejects_paths_that_cannot_round_trip_as_chips(cx: &mut gpui::TestAppContext) {
        let input = cx.new(|cx| ComposerInput::new("Draft", cx));
        input.update(cx, |input, cx| {
            input.enable_mentions();
            input.set_text("See @src", cx);
            for path in [
                "src/a\nb.rs",
                "src/a\rb.rs",
                "src/a\tb.rs",
                "",
                "../secret",
                "https://example.com",
            ] {
                input.replace_mention(4..8, path, false, cx);
                assert_eq!(input.text(), "See @src", "{path:?}");
                assert!(input.undo_stack.is_empty());
            }
            input.replace_mention(4..8, "src/café [draft].rs", false, cx);
            assert_eq!(input.projection.mentions.len(), 1);
            assert_eq!(input.projection.mentions[0].0.path, "src/café [draft].rs");
        });
    }

    #[gpui::test]
    fn quoted_list_indentation_preserves_containers_and_selection(cx: &mut gpui::TestAppContext) {
        with_composer_input(cx, |input, window, cx| {
            for original in ["> - café\n> - [x] done", "> > - café\r\n> > - [x] done"] {
                input.set_text(original, cx);
                input.selected_range = 0..original.len();
                input.selection_reversed = true;
                input.refresh_projection();
                assert!(input.indent_list(false, window, cx));
                let indented = original.replace("- ", "  - ");
                assert_eq!(input.text(), indented);
                assert_eq!(input.selected_range, 0..indented.len());
                assert!(input.selection_reversed);
                assert!(input.indent_list(true, window, cx));
                assert_eq!(input.text(), original);
                assert_eq!(input.selected_range, 0..original.len());
                assert!(input.selection_reversed);
                input.undo(&Undo, window, cx);
                assert_eq!(input.text(), indented);
                input.undo(&Undo, window, cx);
                assert_eq!(input.text(), original);
            }
            input.set_text("> ```\n> - literal\n> ```", cx);
            input.move_to(input.text().find("literal").unwrap(), cx);
            assert!(!input.indent_list(false, window, cx));
            input.set_text(
                ">     - literal code that wraps over several rows\n\nactive",
                cx,
            );
            input.layout_text(px(160.), &window.text_style(), window, cx);
            assert_eq!(input.line_indents[0], px(0.));
            assert!(input.projection.display.starts_with(">     - literal"));
        });
    }

    #[gpui::test]
    fn dropped_chip_replacement_rebuilds_same_length_layout(cx: &mut gpui::TestAppContext) {
        with_composer_input(cx, |input, window, cx| {
            input.set_text(local_file_link("src/a.rs", false), cx);
            input.layout_text(px(320.), &window.text_style(), window, cx);
            let rebuilds = input.layout_rebuilds;
            input.selected_range = 0..input.content.len();
            assert!(input.insert_dropped_mention("src/b.rs", false, cx));
            assert!(input.needs_measure);
            input.layout_text(px(320.), &window.text_style(), window, cx);
            assert_eq!(input.layout_rebuilds, rebuilds + 1);
            assert!(input.projection.display.contains("b.rs"));
            input.set_text("    - code\n\nactive", cx);
            input.layout_text(px(160.), &window.text_style(), window, cx);
            assert_eq!(input.line_indents[0], px(0.));
            input.move_to(7, cx);
            assert!(!input.indent_list(false, window, cx));
            assert_eq!(input.text(), "    - code\n\nactive");
        });
    }

    #[gpui::test]
    fn multiline_selection_exposes_all_selected_markdown_source(cx: &mut gpui::TestAppContext) {
        let input = cx.new(|cx| ComposerInput::new("Draft", cx));
        input.update(cx, |input, cx| {
            input.enable_mentions();
            input.set_text("**first**\n_second_\nactive", cx);
            input.selected_range = 2..18;
            input.refresh_projection();
            assert!(input.projection.display.starts_with("**first**\n_second_"));
            input.selection_reversed = true;
            input.refresh_projection();
            assert!(input.projection.display.starts_with("**first**\n_second_"));
            input.selected_range = input.content.len()..input.content.len();
            input.refresh_projection();
            assert!(input.projection.display.starts_with("first\nsecond"));
        });
    }

    #[test]
    fn rich_projection_keeps_unicode_offsets_and_atomic_invocations() {
        let invocation = space_proto::invocation::Invocation::Skill {
            command: None,
            name: "bla-bla:bla-bla".into(),
            path: "/repo/SKILL.md".into(),
        };
        let raw = format!("**café** {} end\nactive", invocation.link());
        let active = raw.rfind('\n').unwrap() + 1..raw.len();
        let projection = TextProjection::rich(&raw, Some(active), None);
        assert!(projection.display.starts_with("café"));
        assert!(projection.display.contains("Bla\u{00A0}Bla"));
        assert!(!projection.display.contains('$'));
        assert_eq!(projection.mentions.len(), 1);
        let (link, display) = &projection.mentions[0];
        assert_eq!(projection.raw_to_display(link.range.start), display.start);
        assert_eq!(projection.display_to_raw(display.end), link.range.end);
        assert_eq!(
            projection.normalize_range(link.range.start + 1..link.range.end - 1),
            link.range
        );
        assert_eq!(
            projection.previous_boundary(link.range.end),
            Some(link.range.start)
        );
        let (sent, _) = sent_mention_display(&raw).unwrap();
        assert!(sent.contains("bla-bla:bla-bla"));
        assert!(!sent.contains('$'));
        assert!(sent.starts_with("**café**"));
    }

    #[test]
    fn invocation_completion_rejects_code_paths_currency_and_escapes() {
        for text in [
            "cost $100",
            "word$review",
            "\\$review",
            "`$review",
            "```\n$review",
            "path/$review",
        ] {
            assert!(invocation_token(text, text.len(), '$').is_none(), "{text}");
        }
        for text in [
            "use $review",
            "- $review",
            "($review",
            "first\n$review",
            "hello\u{00a0}$review",
        ] {
            assert_eq!(
                invocation_token(text, text.len(), '$').unwrap().query,
                "review"
            );
        }
        assert!(slash_token("try /usr/bin", 12).is_none());
        assert!(mention_token("`@file", 6).is_none());
    }

    #[gpui::test]
    fn rich_editor_selection_lists_and_undo(cx: &mut gpui::TestAppContext) {
        with_composer_input(cx, |input, window, cx| {
            input.set_text("hello café world\n- item", cx);
            assert_eq!(input.selection_unit(PressIntent::Word, 8), 6..11);
            input.drag_unit = Some((PressIntent::Word, 6..11));
            input.drag_select_to(2, cx);
            assert_eq!(input.selected_range, 0..11);
            assert!(input.selection_reversed);
            input.drag_select_to(14, cx);
            assert_eq!(input.selected_range, 6..17);
            input.move_to(input.content.len(), cx);
            input.newline(&Newline, window, cx);
            assert!(input.content.ends_with("\n- "));
            input.undo(&Undo, window, cx);
            assert!(input.content.ends_with("\n- item"));
            input.redo(&Redo, window, cx);
            input.newline(&Newline, window, cx);
            assert!(input.content.ends_with("item\n"));
        });
    }

    #[gpui::test]
    fn rendered_word_selection_uses_pointer_hit_testing(cx: &mut gpui::TestAppContext) {
        let (_dir, handle) = composer_focus_window(cx);
        let input = handle
            .read_with(cx, |composer, _| composer.input.clone())
            .unwrap();
        input.update(cx, |input, cx| input.set_text("hello café world", cx));
        cx.update_window(handle.into(), |_, window, cx| {
            window.draw(cx).clear();
            let position = {
                let editor = input.read(cx);
                let local = editor.point_for_index(8).unwrap();
                editor.last_bounds.unwrap().origin + local + point(px(1.0), px(5.0))
            };
            window.dispatch_event(
                gpui::PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position,
                    click_count: 2,
                    ..Default::default()
                }),
                cx,
            );
            assert_eq!(input.read(cx).selected_range, 6..11);
            window.dispatch_event(
                gpui::PlatformInput::MouseUp(MouseUpEvent {
                    button: MouseButton::Left,
                    position,
                    ..Default::default()
                }),
                cx,
            );
            window.dispatch_event(
                gpui::PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position,
                    click_count: 3,
                    ..Default::default()
                }),
                cx,
            );
            assert_eq!(input.read(cx).selected_range, 0..17);
        })
        .unwrap();
    }

    #[test]
    fn multi_click_selects_words_and_lines() {
        assert_eq!(press_intent(1, false), PressIntent::PlaceCaret);
        assert_eq!(press_intent(1, true), PressIntent::ExtendSelection);
        assert_eq!(press_intent(2, false), PressIntent::Word);
        assert_eq!(press_intent(3, false), PressIntent::Line);
        assert_eq!(word_range("hello café world", 8), 6..11);
        assert_eq!(word_range("hello world", 3), 0..5);
    }

    #[test]
    fn message_enter_bindings_cover_both_platform_modifiers() {
        for modifier in ["cmd-enter", "ctrl-enter"] {
            for (behavior, action) in [
                (
                    ComposerSendBehavior::Enter,
                    MessageEnterBindingAction::Submit,
                ),
                (
                    ComposerSendBehavior::ModEnter,
                    MessageEnterBindingAction::NewlineOrAccept,
                ),
            ] {
                assert_eq!(
                    message_enter_bindings(behavior, modifier),
                    vec![
                        MessageEnterBinding {
                            keystroke: "enter".into(),
                            action
                        },
                        MessageEnterBinding {
                            keystroke: modifier.into(),
                            action: MessageEnterBindingAction::ModifiedSubmit,
                        },
                    ]
                );
            }
        }
    }

    #[test]
    fn enter_accepts_a_completion_before_submit_or_newline() {
        assert_eq!(
            enter_outcome(true, EnterOutcome::Submit),
            EnterOutcome::AcceptCompletion
        );
        assert_eq!(
            enter_outcome(true, EnterOutcome::Newline),
            EnterOutcome::AcceptCompletion
        );
        assert_eq!(
            enter_outcome(false, EnterOutcome::Submit),
            EnterOutcome::Submit
        );
        assert_eq!(
            enter_outcome(false, EnterOutcome::Newline),
            EnterOutcome::Newline
        );
    }

    #[test]
    fn wizard_borrows_the_generic_enter_context_only_while_active() {
        assert_eq!(message_input_context(false), MESSAGE_COMPOSER_CONTEXT);
        assert_eq!(message_input_context(true), GENERIC_COMPOSER_CONTEXT);
    }

    #[test]
    fn stable_outer_width_only_schedules_reflow_on_real_changes() {
        assert!(composer_width_changed(None, 400.0));
        assert!(!composer_width_changed(Some(400.0), 400.0));
        assert!(!composer_width_changed(Some(400.0), 400.5));
        assert!(composer_width_changed(Some(400.0), 400.51));
    }

    fn tooltip_target(range: Range<usize>, path: &str) -> MentionTooltipTarget {
        MentionTooltipTarget {
            range,
            path: path.into(),
            attachment: None,
            annotation: None,
        }
    }

    #[test]
    fn mention_tooltip_wait_survives_pointer_jitter_and_promotes_once() {
        let target = tooltip_target(3..20, "src/composer.rs");
        let waiting = MentionTooltipPhase::Waiting {
            target: target.clone(),
            generation: 1,
        };
        let restarted = mention_tooltip_reduce(waiting.clone(), Some(target.clone()), false, 2);
        assert_eq!(restarted, waiting);
        assert!(matches!(
            restarted,
            MentionTooltipPhase::Waiting { generation: 1, .. }
        ));
        assert_eq!(
            mention_tooltip_promote(restarted.clone(), 2, true),
            restarted,
            "a stale timer must not reveal the tooltip"
        );
        let visible = mention_tooltip_promote(restarted, 1, true);
        assert!(matches!(
            visible,
            MentionTooltipPhase::Visible { generation: 1, .. }
        ));
        assert_eq!(
            mention_tooltip_reduce(visible.clone(), Some(target), false, 3),
            visible,
            "one visible activation keeps its presentation generation stable"
        );
    }

    #[test]
    fn mention_tooltip_changes_target_and_cancels_disappeared_target() {
        let first = tooltip_target(0..10, "src/a.rs");
        let second = tooltip_target(20..30, "src/a.rs");
        let visible = MentionTooltipPhase::Visible {
            target: first,
            generation: 4,
        };
        assert!(matches!(
            mention_tooltip_reduce(visible, Some(second), false, 5),
            MentionTooltipPhase::Waiting { generation: 5, .. }
        ));
        assert_eq!(
            mention_tooltip_promote(
                MentionTooltipPhase::Waiting {
                    target: tooltip_target(20..30, "src/a.rs"),
                    generation: 5,
                },
                5,
                false,
            ),
            MentionTooltipPhase::Hidden
        );
    }

    #[test]
    fn mention_tooltip_stays_visible_over_chip_or_popup_only() {
        assert!(mention_tooltip_contains(true, false));
        assert!(mention_tooltip_contains(false, true));
        assert!(!mention_tooltip_contains(false, false));
    }

    #[test]
    fn mention_wash_moves_wholly_to_the_next_visual_row_at_a_wrap() {
        assert_eq!(
            display_row_segments(12..24, [12, 40]),
            vec![(1, 12, 12..24)]
        );
        assert_eq!(
            display_row_segments(8..24, [12, 40]),
            vec![(0, 0, 8..12), (1, 12, 12..24)]
        );
    }

    #[test]
    fn mention_token_requires_a_token_boundary_and_tracks_full_token() {
        assert_eq!(
            mention_token("Fix @src/com", 12),
            Some(MentionToken {
                range: 4..12,
                query: "src/com".into(),
            })
        );
        assert!(mention_token("mail@example.com", 16).is_none());
        assert!(mention_token("word@file", 9).is_none());
        assert!(mention_token("path/@file", 10).is_none());
        assert_eq!(
            mention_token("See (@lib", 9).map(|token| token.range),
            Some(5..9)
        );
    }

    #[gpui::test]
    fn delayed_catalogs_cannot_replace_current_harness_or_preferences(
        cx: &mut gpui::TestAppContext,
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let _runtime = runtime.enter();
        let directory = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            crate::settings::init(crate::settings::UiSettings::default(), directory.path(), cx);
        });
        let (out, mut requests) = tokio::sync::mpsc::channel(64);
        let (replies, inbound) = tokio::sync::mpsc::channel(64);
        let state = cx.new(|_| AppState::new());
        state.update(cx, |state, _| {
            state.set_test_engine(crate::state::EngineHandle::from_test_client(
                space_rpc::RpcClient::new(out, inbound),
            ));
            state.chats = crate::settings::SKILL_COMPLETION_HARNESSES
                .iter()
                .enumerate()
                .map(|(index, (harness, _))| {
                    serde_json::from_value(serde_json::json!({
                        "id": format!("chat-{index}"), "deviceId": "host", "archived": false,
                        "cwd": format!("/worktree-{index}"), "createdAt": chrono::Utc::now(),
                        "config": { "harness": harness, "sandbox": "workspace-write" }
                    }))
                    .unwrap()
                })
                .collect();
        });
        let composer = cx.new(|cx| Composer::new(state.clone(), cx));
        let mut delayed = Vec::new();
        for (index, (harness, _)) in crate::settings::SKILL_COMPLETION_HARNESSES
            .iter()
            .enumerate()
        {
            state.update(cx, |state, cx| {
                state.selected_chat = Some(format!("chat-{index}"));
                cx.notify();
            });
            cx.run_until_parked();
            composer.update(cx, |composer, cx| {
                composer
                    .input
                    .update(cx, |input, cx| input.set_text("/", cx));
            });
            cx.run_until_parked();
            let mut batch = Vec::new();
            while let Ok(frame) = requests.try_recv() {
                let frame: space_rpc::ClientFrame = serde_json::from_str(&frame).unwrap();
                if matches!(
                    frame.method.as_deref(),
                    Some(methods::LIST_COMMANDS | methods::LIST_SKILLS)
                ) {
                    assert_eq!(
                        frame.params["harness"],
                        serde_json::to_value(harness).unwrap()
                    );
                    assert_eq!(frame.params["cwd"], format!("/worktree-{index}"));
                    batch.push(frame);
                }
            }
            assert_eq!(batch.len(), 2, "catalog requests for {harness:?}");
            delayed.extend(batch);
        }

        state.update(cx, |state, cx| {
            state.chats.last_mut().unwrap().cwd = Some("/current-checkout".into());
            cx.notify();
        });
        cx.update(|cx| {
            crate::settings::update(crate::settings::SavePolicy::Immediate, cx, |settings| {
                settings.skill_completion_by_harness.insert(
                    HarnessId::Opencode,
                    crate::settings::SkillCompletionSettings {
                        dollar: true,
                        separate_from_slash: true,
                    },
                );
            });
        });
        cx.run_until_parked();
        let mut current = Vec::new();
        while let Ok(frame) = requests.try_recv() {
            let frame: space_rpc::ClientFrame = serde_json::from_str(&frame).unwrap();
            if matches!(
                frame.method.as_deref(),
                Some(methods::LIST_COMMANDS | methods::LIST_SKILLS)
            ) {
                assert_eq!(frame.params["cwd"], "/current-checkout");
                current.push(frame);
            }
        }
        assert_eq!(current.len(), 2);
        let respond = |frames: Vec<space_rpc::ClientFrame>, name: &str| {
            for frame in frames {
                let value = if frame.method.as_deref() == Some(methods::LIST_COMMANDS) {
                    serde_json::json!([{ "name": name, "description": "Provider command" }])
                } else {
                    serde_json::json!([{ "name": format!("{name}-skill"), "path": "/skills/SKILL.md", "description": "Skill", "enabled": true }])
                };
                replies
                    .try_send(
                        serde_json::to_string(&space_rpc::ServerFrame {
                            id: frame.id,
                            ok: Some(value),
                            ..Default::default()
                        })
                        .unwrap(),
                    )
                    .unwrap();
            }
            runtime.block_on(async { tokio::task::yield_now().await });
        };
        respond(current, "current-command");
        cx.run_until_parked();
        let visible_names = |composer: &Composer| {
            let rows = composer.slash_cache.get(&composer.slash.context).unwrap();
            composer
                .slash
                .filtered
                .iter()
                .map(|&index| rows[index].name.clone())
                .collect::<Vec<_>>()
        };
        let current_names = composer.read_with(cx, |composer, _| {
            assert!(!composer.slash.loading);
            let names = visible_names(composer);
            assert!(names.iter().any(|name| name == "current-command"));
            assert!(
                !names.iter().any(|name| name.ends_with("-skill")),
                "separated slash menu must exclude skills"
            );
            names
        });

        delayed.reverse();
        respond(delayed, "stale-command");
        cx.run_until_parked();
        composer.read_with(cx, |composer, _| {
            assert_eq!(visible_names(composer), current_names);
            assert_eq!(composer.slash.harness, Some(HarnessId::Opencode));
        });

        composer.update(cx, |composer, cx| composer.update_slash("$", 1, cx));
        cx.run_until_parked();
        let mut skill_requests = Vec::new();
        while let Ok(frame) = requests.try_recv() {
            let frame: space_rpc::ClientFrame = serde_json::from_str(&frame).unwrap();
            if matches!(
                frame.method.as_deref(),
                Some(methods::LIST_COMMANDS | methods::LIST_SKILLS)
            ) {
                assert_eq!(frame.method.as_deref(), Some(methods::LIST_SKILLS));
                skill_requests.push(frame);
            }
        }
        assert_eq!(skill_requests.len(), 1);
        respond(skill_requests, "current");
        cx.run_until_parked();
        let mut names = ["current-skill".to_string(), "current-command".to_string()];
        for (index, token) in ["$", "/", "$", "/"].into_iter().enumerate() {
            let kind = usize::from(token == "/");
            composer.update(cx, |composer, cx| {
                composer.reset_slash(None, cx);
                composer.update_slash("ordinary prose ", 15, cx);
                composer.update_slash(token, token.len(), cx);
                assert!(composer.slash.loading, "each open refreshes the catalog");
                assert!(
                    visible_names(composer).contains(&names[kind]),
                    "warm rows stay visible"
                );
                let query = format!("{token}refreshed");
                composer.update_slash(&query, query.len(), cx);
            });
            cx.run_until_parked();
            let mut refresh = Vec::new();
            while let Ok(frame) = requests.try_recv() {
                let frame: space_rpc::ClientFrame = serde_json::from_str(&frame).unwrap();
                if matches!(
                    frame.method.as_deref(),
                    Some(methods::LIST_COMMANDS | methods::LIST_SKILLS)
                ) {
                    refresh.push(frame);
                }
            }
            assert_eq!(
                refresh.len(),
                if token == "$" { 1 } else { 2 },
                "typing shares the open's request"
            );
            let fresh = format!("refreshed-{index}");
            respond(refresh, &fresh);
            cx.run_until_parked();
            let expected = if token == "$" {
                format!("{fresh}-skill")
            } else {
                fresh
            };
            composer.read_with(cx, |composer, _| {
                assert!(!composer.slash.loading);
                assert_eq!(visible_names(composer), [expected.clone()]);
                assert!(
                    !composer.slash_cache[&composer.slash.context]
                        .iter()
                        .any(|row| row.name == names[kind]),
                    "removed catalog entries must disappear"
                );
            });
            names[kind] = expected;
        }
    }

    #[gpui::test]
    fn reconnect_reconsiders_unchanged_completion_tokens(cx: &mut gpui::TestAppContext) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let _runtime = runtime.enter();
        let (_dir, handle) = composer_focus_window(cx);
        handle
            .update(cx, |composer, _, cx| {
                composer
                    .input
                    .update(cx, |input, cx| input.set_text("/model", cx));
                composer.on_input_edited(cx);
                let old_context = composer.slash.context.clone();
                let old_request = composer.slash.request;
                composer.state.update(cx, |state, _| {
                    state.connection = crate::state::ConnectionStatus::Ready
                });
                composer.on_state_changed(cx);
                assert_ne!(composer.slash.context, old_context);
                assert!(composer.slash.request > old_request);
                assert!(composer.slash.token.is_some());
                let context = composer.completion_connection_context(cx);
                let (out, _server) = tokio::sync::mpsc::channel(4);
                let (_incoming, inbound) = tokio::sync::mpsc::channel(4);
                composer.state.update(cx, |state, _| {
                    state.set_test_engine(crate::state::EngineHandle::from_test_client(
                        space_rpc::RpcClient::new(out, inbound),
                    ))
                });
                assert_ne!(composer.completion_connection_context(cx), context);
            })
            .unwrap();
    }

    #[gpui::test]
    fn explicit_navigation_breaks_undo_runs_but_backspace_remains_coalesced(
        cx: &mut gpui::TestAppContext,
    ) {
        with_composer_input(cx, |input, window, cx| {
            input.set_text("", cx);
            input.replace_text_in_range(None, "a", window, cx);
            input.move_to(0, cx);
            input.move_to(1, cx);
            input.replace_text_in_range(None, "b", window, cx);
            input.undo(&Undo, window, cx);
            assert_eq!(input.text(), "a");
            input.set_text("abcd", cx);
            input.backspace(&Backspace, window, cx);
            input.backspace(&Backspace, window, cx);
            input.undo(&Undo, window, cx);
            assert_eq!(input.text(), "abcd");
        });
    }

    #[gpui::test]
    fn unmarking_ime_reopens_completion_without_another_keystroke(cx: &mut gpui::TestAppContext) {
        let (_dir, handle) = composer_focus_window(cx);
        handle
            .update(cx, |composer, window, cx| {
                composer.input.update(cx, |input, cx| {
                    input.set_text("", cx);
                    input.replace_and_mark_text_in_range(None, "/model", None, window, cx);
                });
            })
            .unwrap();
        cx.run_until_parked();
        handle
            .update(cx, |composer, window, cx| {
                assert!(composer.slash.token.is_none());
                composer
                    .input
                    .update(cx, |input, cx| input.unmark_text(window, cx));
            })
            .unwrap();
        cx.run_until_parked();
        handle
            .read_with(cx, |composer, _| assert!(composer.slash.token.is_some()))
            .unwrap();
    }

    #[gpui::test]
    fn copying_part_of_a_literal_example_preserves_its_source(cx: &mut gpui::TestAppContext) {
        let input = cx.new(|cx| ComposerInput::new("Draft", cx));
        input.update(cx, |input, cx| {
            input.enable_mentions();
            for reference in [
                local_file_link("src/a.rs", false),
                space_proto::invocation::Invocation::Command {
                    name: "review".into(),
                }
                .link(),
            ] {
                for document in [
                    format!("`{reference}`"),
                    format!("```\n{reference}\n```"),
                    format!("![example {reference}](image.png)"),
                ] {
                    input.set_text(&document, cx);
                    let start = document.find(&reference).unwrap();
                    input.selected_range = start..start + reference.len();
                    assert_eq!(
                        input.clipboard_selection(),
                        Some((reference.clone(), reference.clone()))
                    );
                }
            }
        });
    }

    #[gpui::test]
    fn masked_input_shows_bullets_and_keeps_its_text_off_the_clipboard(
        cx: &mut gpui::TestAppContext,
    ) {
        let input = cx.new(|cx| ComposerInput::new("API key", cx).with_masked());
        input.update(cx, |input, cx| {
            input.set_text("sk-é9", cx);
            input.refresh_projection();
            assert_eq!(input.projection.display, MASK_GLYPH.to_string().repeat(5));

            for (bullet, (raw, _)) in input.content.char_indices().enumerate() {
                let display = input.projection.raw_to_display(raw);
                assert_eq!(display, bullet * MASK_GLYPH.len_utf8());
                assert_eq!(input.projection.display_to_raw(display), raw);
            }
            assert_eq!(
                input.projection.raw_to_display(input.content.len()),
                input.projection.display.len()
            );
            input.selected_range = 0..input.content.len();
            assert_eq!(input.clipboard_selection(), None);
            assert_eq!(input.previous_word_boundary(4), 0);
            assert_eq!(input.next_word_boundary(1), input.content.len());
            assert_eq!(input.text(), "sk-é9");
        });
    }

    #[gpui::test]
    fn changing_slash_skill_preference_invalidates_open_completion(cx: &mut gpui::TestAppContext) {
        let (_dir, handle) = composer_focus_window(cx);
        handle
            .update(cx, |composer, _, cx| {
                composer
                    .input
                    .update(cx, |input, cx| input.set_text("/review", cx));
                composer.on_input_edited(cx);
                composer
                    .slash_cache
                    .insert(composer.slash.context.clone(), vec![]);
            })
            .unwrap();
        let (context, request) = handle
            .read_with(cx, |composer, _| {
                (composer.slash.context.clone(), composer.slash.request)
            })
            .unwrap();
        cx.update(|cx| {
            crate::settings::update(crate::settings::SavePolicy::Immediate, cx, |s| {
                s.skills_in_slash_menu = true
            });
        });
        cx.run_until_parked();
        handle
            .read_with(cx, |composer, _| {
                assert_ne!(composer.slash.context, context);
                assert!(
                    composer.slash.request > request,
                    "late responses must be rejected"
                );
                assert!(!composer.slash_cache.contains_key(&context));
                assert!(
                    composer
                        .slash_cache
                        .values()
                        .flatten()
                        .all(|row| row.workspace_command.is_some())
                );
                assert_eq!(composer.slash.token.as_ref().unwrap().query, "review");
            })
            .unwrap();
    }

    #[gpui::test]
    fn unchanged_mention_refreshes_when_its_workspace_changes(cx: &mut gpui::TestAppContext) {
        let (_dir, handle) = composer_focus_window(cx);
        handle
            .update(cx, |composer, _, cx| {
                composer
                    .input
                    .update(cx, |input, cx| input.set_text("@src", cx));
                composer.on_input_edited(cx);
                composer.mention.context = "departing-worktree".into();
                composer.mention.token = mention_token("@src", 4);
                let old_request = composer.mention.request;
                composer.on_input_edited(cx);
                assert_ne!(composer.mention.context, "departing-worktree");
                assert!(composer.mention.request > old_request);
                assert!(!mention_response_is_current(&composer.mention, old_request));
                let context = composer.mention.context.clone();
                composer.reset_mention(Some((0..4, "@src".into())), cx);
                assert_eq!(composer.mention.context, context);
                composer.on_input_edited(cx);
                assert!(
                    composer.mention.token.is_none(),
                    "Escape must stay dismissed in the same workspace"
                );
            })
            .unwrap();
    }

    fn completion_token(text: &str, cursor: usize, prefix: char) -> Option<MentionToken> {
        if prefix == '@' {
            mention_token(text, cursor)
        } else {
            invocation_token(text, cursor, prefix)
        }
    }

    #[test]
    fn completion_respects_markdown_containers_and_destinations() {
        for prefix in ['@', '$', '/'] {
            let token = |text: &str, cursor| completion_token(text, cursor, prefix);
            for container in [">", ">>", "> >", "- >", "> first\n>"] {
                let text = format!("{container}{prefix}review");
                let found = token(&text, text.len()).unwrap();
                assert_eq!(found.range, container.len()..text.len(), "{text:?}");
            }
            for literal in ["comparison >", "> comparison >", "    >", "\\>"] {
                let text = format!("{literal}{prefix}review");
                assert!(token(&text, text.len()).is_none(), "{text:?}");
            }
            for link in [
                format!("[label]({prefix}review)"),
                format!("[label]({prefix}review"),
                format!("![label]({prefix}review)"),
                format!("[{prefix}review](https://example.com)"),
            ] {
                let cursor = link.find("review").unwrap() + "review".len();
                assert!(token(&link, cursor).is_none(), "{link:?}");
            }
            let after_link = format!("[label](url) ({prefix}review");
            assert!(token(&after_link, after_link.len()).is_some());
        }
        let canonical = space_proto::invocation::Invocation::Command {
            name: "review".into(),
        }
        .link();
        assert!(slash_token(&canonical, canonical.find("review").unwrap() + 6).is_none());
    }

    #[test]
    fn completion_keeps_multiline_and_reference_destinations_literal() {
        for prefix in ['@', '$', '/'] {
            let token = |text: &str, cursor| completion_token(text, cursor, prefix);
            for source in [
                format!("[label](\n{prefix}review"),
                format!("[label](foo\n {prefix}review"),
                format!("[label](url \"title\n {prefix}review"),
                format!("[id]: {prefix}review"),
                format!("[id]:\n  {prefix}review"),
                format!("> [id]: {prefix}review"),
                format!("[id]: url\n[id]: {prefix}review"),
                format!("[id]: url\n[id]:\n  {prefix}review"),
                format!("[outer]([inner\\]({prefix}review"),
                format!("<!-- {prefix}review -->"),
            ] {
                let cursor = source.find("review").unwrap() + "review".len();
                assert!(token(&source, cursor).is_none(), "{source:?}");
            }
            for source in [
                format!("[label](unfinished\n\n{prefix}review"),
                format!("[label](unfinished\n- {prefix}review"),
                format!("[id]: url\n\n{prefix}review"),
                format!("[label\\]({prefix}review"),
                format!("[label](url)\n{prefix}review"),
                format!("- first\n- {prefix}review"),
                format!("- first\n\n- {prefix}review"),
                format!("- first\n  - {prefix}review"),
                format!("> - {prefix}review"),
                prefix.to_string(),
            ] {
                assert!(token(&source, source.len()).is_some(), "{source:?}");
            }
        }
    }

    #[test]
    fn completion_closes_at_parsed_emphasis_delimiters() {
        for prefix in ['@', '$', '/'] {
            let token = |text: &str, cursor| completion_token(text, cursor, prefix);
            for delimiter in ["_", "**", "***", "~~"] {
                let source = format!("{delimiter}see {prefix}review{delimiter}");
                let closing = source.len() - delimiter.len();
                assert_eq!(token(&source, closing).unwrap().range.end, closing);
                for cursor in closing + 1..=source.len() {
                    assert!(token(&source, cursor).is_none(), "{source:?}@{cursor}");
                }
            }
        }
    }

    #[test]
    fn invocation_tokens_preserve_unicode_graphemes() {
        for name in ["réview", "re\u{301}view", "確認", "レビュー"] {
            for prefix in ['$', '/'] {
                let text = format!("please {prefix}{name}");
                let token = invocation_token(&text, text.len(), prefix).unwrap();
                assert_eq!(token.query, name);
                assert_eq!(&text[token.range], format!("{prefix}{name}"));
            }
        }
        let text = "$re\u{301}view";
        let token = invocation_token(text, 3, '$').unwrap();
        assert_eq!(token.query, "re");
        assert_eq!(token.range, 0..text.len());
        for text in ["$🧑", "$٣", "$12", "$re/view", "$\u{301}"] {
            assert!(
                invocation_token(text, text.len(), '$').is_none(),
                "{text:?}"
            );
        }
        assert!(invocation_token("$é", 2, '$').is_none());
    }

    #[test]
    fn file_completion_retains_parsed_emphasis_closing_delimiters() {
        for (text, suffix) in [
            ("**see @src**", "**"),
            ("_see @src_", "_"),
            ("~~see @src~~", "~~"),
            ("***see @src***", "***"),
        ] {
            let cursor = text.find("@src").unwrap() + 4;
            let token = mention_token(text, cursor).unwrap();
            assert_eq!(&text[token.range.end..], suffix, "{text:?}");
            assert_eq!(&text[token.range], "@src");
        }
        assert_eq!(
            mention_token("@file*name.rs", 13).unwrap().query,
            "file*name.rs"
        );
    }

    #[test]
    fn file_completion_preserves_surrounding_delimiters() {
        for (text, end) in [("(@src)", 5), ("[@src]", 5), ("{@src}", 5)] {
            let token = mention_token(text, end).unwrap();
            assert_eq!(token.range, 1..end);
            assert_eq!(token.query, "src");
            assert!(mention_token(text, text.len()).is_none());
        }
        assert_eq!(mention_token("@src/(draft).rs", 15).unwrap().range, 0..15);
        assert!(mention_token("\\@src", 5).is_none());
    }

    #[test]
    fn legacy_host_commands_remain_literal_and_saved_references_need_an_update() {
        use space_proto::invocation::Invocation;
        let command = Invocation::Command {
            name: "compact".into(),
        };
        assert_eq!(invocation_insertion(&command, false), "/compact");
        assert_eq!(invocation_insertion(&command, true), command.link());
        let skill = Invocation::Skill {
            name: "review".into(),
            path: "/repo/SKILL.md".into(),
            command: None,
        };
        for reference in [
            command.link(),
            skill.link(),
            local_file_link("src/lib.rs", false),
        ] {
            assert!(references_require_update(&reference, false));
            assert!(!references_require_update(&reference, true));
            for literal in [
                format!("`{reference}`"),
                format!("    {reference}"),
                format!("\\{reference}"),
            ] {
                assert!(!references_require_update(&literal, false));
            }
        }
        assert!(!references_require_update("/compact", false));
    }

    #[test]
    fn partial_discovery_keeps_commands_and_skills_independently() {
        let command = SlashCommand {
            name: "review".into(),
            description: String::new(),
            input_hint: None,
        };
        let skill = space_proto::invocation::Skill {
            command: None,
            name: "review".into(),
            path: "/repo/SKILL.md".into(),
            description: String::new(),
            enabled: true,
        };
        let (rows, supported, warning) = merge_invocation_results(
            Ok(vec![command]),
            Err(RpcError::UnknownMethod("ListSkills".into())),
            false,
        )
        .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].invocation.prefix(), '/');
        assert!(supported && warning.is_some());
        assert_eq!(invocation_insertion(&rows[0].invocation, false), "/review");
        let (rows, _, warning) = merge_invocation_results(
            Err(RpcError::Failed("commands unavailable".into())),
            Ok(Some(vec![skill])),
            false,
        )
        .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].invocation.prefix(), '$');
        assert!(warning.is_some());
        assert!(merge_invocation_results(Ok(vec![]), Err(RpcError::Closed), true).is_err());
        let (rows, supported, warning) =
            merge_invocation_results(Ok(vec![]), Ok(None), true).unwrap();
        assert!(rows.is_empty() && !supported && warning.is_none());
    }

    #[gpui::test]
    fn commands_complete_inline_and_partial_discovery_retries(cx: &mut gpui::TestAppContext) {
        let (_dir, handle) = composer_focus_window(cx);
        handle
            .update(cx, |composer, _, cx| {
                for text in [
                    "https://example/review",
                    "/repo/review/",
                    "`/review",
                    "```\n/review",
                ] {
                    composer.update_slash(text, text.len(), cx);
                    assert!(composer.slash.token.is_none(), "{text}");
                }
                for text in [
                    "/review",
                    "  /review",
                    "please $review",
                    "please /review",
                    "(/review",
                    "first\n/review",
                ] {
                    composer.update_slash(text, text.len(), cx);
                    assert!(composer.slash.token.is_some(), "{text}");
                }
                composer
                    .slash_cache
                    .insert(composer.slash.context.clone(), vec![]);
                composer.slash.error = Some("Skills unavailable".into());
                composer.reset_slash(None, cx);
                assert!(composer.slash_cache.is_empty());
            })
            .unwrap();
    }

    #[test]
    fn every_harness_respects_both_skill_completion_toggles() {
        use crate::settings::SkillCompletionSettings;
        for (harness, _) in crate::settings::SKILL_COMPLETION_HARNESSES {
            for dollar in [false, true] {
                for separate_from_slash in [false, true] {
                    let preferences = SkillCompletionSettings {
                        dollar,
                        separate_from_slash,
                    };
                    let (token, skill, include, _) = completion_trigger("$review", 7, preferences);
                    assert_eq!(token.is_some(), dollar, "{harness:?}");
                    assert_eq!(skill, dollar);
                    assert_eq!(include, dollar || !separate_from_slash);
                    let (token, skill, include, commands) =
                        completion_trigger("/review", 7, preferences);
                    assert!(token.is_some() && !skill && commands);
                    assert_eq!(include, !separate_from_slash);
                    let (token, _, _, commands) =
                        completion_trigger("please /review", 14, preferences);
                    assert!(token.is_some() && commands);
                }
            }
        }
    }

    #[test]
    fn every_harness_catalog_only_offers_round_trippable_references() {
        use space_proto::invocation::{Skill, SkillCommand, invocation_links};
        for (harness, _) in crate::settings::SKILL_COMPLETION_HARNESSES {
            let commands = ["review", "bad\ncommand", "two words"]
                .into_iter()
                .map(|name| SlashCommand {
                    name: name.into(),
                    description: String::new(),
                    input_hint: None,
                })
                .collect();
            let skills = [
                ("审查-é", "/repo/skill dir/SKILL.md", None),
                ("bad name", "/repo/SKILL.md", None),
                ("review", "/repo/bad\npath/SKILL.md", Some("review")),
                ("broken-native", "harness-skill:probe", Some("bad command")),
            ]
            .into_iter()
            .map(|(name, path, command)| Skill {
                name: name.into(),
                path: path.into(),
                description: String::new(),
                enabled: true,
                command: command.map(|name| SkillCommand {
                    name: name.into(),
                    harness,
                }),
            })
            .collect();
            let rows = invocation_candidates(commands, skills);
            assert_eq!(
                rows.iter().map(|row| row.name.as_str()).collect::<Vec<_>>(),
                ["review", "审查-é"],
                "{harness:?}"
            );
            for row in rows {
                assert_eq!(
                    invocation_links(&row.invocation.link())[0].1,
                    row.invocation
                );
            }
        }
    }

    #[test]
    fn separated_native_skills_are_not_left_in_the_command_catalog() {
        use space_proto::invocation::{Skill, SkillCommand};
        for (harness, _) in crate::settings::SKILL_COMPLETION_HARNESSES {
            let commands = vec![
                SlashCommand {
                    name: "review".into(),
                    description: String::new(),
                    input_hint: None,
                },
                SlashCommand {
                    name: "compact".into(),
                    description: String::new(),
                    input_hint: None,
                },
            ];
            let skills = vec![Skill {
                name: "review".into(),
                path: "/repo/SKILL.md".into(),
                description: String::new(),
                enabled: true,
                command: Some(SkillCommand {
                    name: "review".into(),
                    harness,
                }),
            }];
            let rows = invocation_candidates(commands, skills);
            assert_eq!(rows.len(), 2);
            assert_eq!(
                rows.iter()
                    .filter(|row| row.invocation.prefix() == '/')
                    .map(|row| row.name.as_str())
                    .collect::<Vec<_>>(),
                vec!["compact"]
            );
            assert_eq!(rows[1].invocation.prefix(), '$');
        }
    }

    #[test]
    fn combined_invocations_preserve_skill_identity_and_command_collisions() {
        use space_proto::invocation::{Invocation, Skill};
        let commands = vec![SlashCommand {
            name: "review".into(),
            description: "Command".into(),
            input_hint: None,
        }];
        let skills = vec![
            Skill {
                command: None,
                name: "review".into(),
                path: "/a/SKILL.md".into(),
                description: "A".into(),
                enabled: true,
            },
            Skill {
                command: None,
                name: "review".into(),
                path: "/b/SKILL.md".into(),
                description: "B".into(),
                enabled: true,
            },
            Skill {
                command: None,
                name: "hidden".into(),
                path: "/c/SKILL.md".into(),
                description: String::new(),
                enabled: false,
            },
        ];
        assert_eq!(invocation_candidates(commands.clone(), vec![]).len(), 1);
        let dollar = invocation_candidates(vec![], skills.clone());
        assert_eq!(dollar.len(), 2);
        let slash = invocation_candidates(commands, skills);
        assert_eq!(slash.len(), 3);
        assert!(matches!(slash[0].invocation, Invocation::Command { .. }));
        for candidate in &slash[1..] {
            assert!(matches!(candidate.invocation, Invocation::Skill { .. }));
            assert!(candidate.invocation.prompt_text().contains("SKILL.md"));
        }
        assert_ne!(slash[1].invocation, slash[2].invocation);
    }

    #[test]
    fn slash_token_opens_at_prose_boundaries() {
        assert_eq!(
            slash_token("/comp", 5),
            Some(MentionToken {
                range: 0..5,
                query: "comp".into(),
            })
        );

        assert_eq!(
            slash_token("/compact now", 3),
            Some(MentionToken {
                range: 0..8,
                query: "co".into(),
            })
        );

        assert_eq!(slash_token("run /compact", 12).unwrap().range, 4..12);

        assert!(slash_token("/goal ship it", 10).is_none());

        assert!(slash_token("/usr/bin", 8).is_none());

        assert!(slash_token("/", 0).is_none());
        assert_eq!(slash_token("/", 1).map(|t| t.query), Some(String::new()));
    }

    #[test]
    fn dismissed_mentions_reject_stale_responses() {
        let mut state = FileMentionState {
            token: mention_token("@src", 4),
            request: 7,
            ..FileMentionState::default()
        };
        assert!(mention_response_is_current(&state, 7));
        state.request += 1;
        state.token = None;
        assert!(!mention_response_is_current(&state, 7));
        assert!(!mention_response_is_current(&state, 8));
    }

    #[test]
    fn file_mentions_serialize_to_strict_local_markdown() {
        let raw = local_file_link("src/a file#[x].rs", false);
        assert_eq!(
            raw,
            "[a file#\\[x\\].rs](space-file:src/a%20file%23%5Bx%5D.rs)"
        );
        let links = file_mention_links(&raw);
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].path, "src/a file#[x].rs");
        assert_eq!(links[0].basename, "a file#[x].rs");
        assert!(!links[0].is_dir());

        let folder = local_file_link("src/components", true);
        assert_eq!(folder, "[components](space-file:src/components/)");
        let links = file_mention_links(&folder);
        assert_eq!(links[0].path, "src/components");
        assert!(links[0].is_dir());
    }

    #[test]
    fn dropped_mentions_are_separated_from_surrounding_text() {
        let link = local_file_link("src/lib.rs", false);
        let (inserted, cursor_advance) =
            dropped_reference("fixnow", 3..3, &link).expect("valid drop");
        assert_eq!(inserted, " [lib.rs](space-file:src/lib.rs) ");
        assert_eq!(cursor_advance, inserted.len());

        let link = local_file_link("src/components", true);
        let (inserted, cursor_advance) =
            dropped_reference("fix now", 3..3, &link).expect("valid drop");
        assert_eq!(inserted, " [components](space-file:src/components/)");
        assert_eq!(cursor_advance, inserted.len() + 1);
    }

    #[test]
    fn file_mentions_reject_external_or_noncanonical_markdown() {
        assert!(file_mention_links("[site](https://example.com/a)").is_empty());
        assert!(file_mention_links("[a.rs](../a.rs)").is_empty());
        assert!(file_mention_links("[a.rs](src/a file.rs)").is_empty());
        assert!(file_mention_links("[other](src/a.rs)").is_empty());
        assert!(file_mention_links("[a.rs](src/a.rs)").is_empty());
        assert!(file_mention_links("[a.rs](src%5Cfake%5Ca.rs)").is_empty());
        assert!(file_mention_links("[a.rs](src/a%0A.rs)").is_empty());
    }

    #[test]
    fn duplicate_mention_basenames_use_unique_suffixes() {
        let raw = format!(
            "{} {}",
            local_file_link("src/one/mod.rs", false),
            local_file_link("src/two/mod.rs", false)
        );
        let projection = TextProjection::new(&raw);
        assert!(projection.display.contains("one/mod.rs"));
        assert!(projection.display.contains("two/mod.rs"));
    }

    #[test]
    fn mention_suffixes_compare_path_components() {
        let links = vec![
            FileMentionLink {
                range: 0..0,
                basename: "mod.rs".into(),
                path: "foo/mod.rs".into(),
                kind: ChipKind::File,
                attachment: None,
                annotation: None,
            },
            FileMentionLink {
                range: 0..0,
                basename: "oomod.rs".into(),
                path: "bar/oomod.rs".into(),
                kind: ChipKind::File,
                attachment: None,
                annotation: None,
            },
        ];
        assert_eq!(
            mention_display_labels(&links),
            vec!["mod.rs".to_string(), "oomod.rs".to_string()]
        );
    }

    #[test]
    fn projection_maps_and_expands_atomic_chip_ranges() {
        let raw = format!("open {} now", local_file_link("src/composer.rs", false));
        let projection = TextProjection::new(&raw);
        let (link, chip) = &projection.mentions[0];
        assert_eq!(
            &projection.display[chip.clone()],
            format!("{MENTION_SIDE_PAD}{CHIP_ICON_SLOT}composer.rs{CHIP_TRAILING_PAD}")
        );
        assert_eq!(projection.display_to_raw(chip.start + 1), link.range.start);
        assert_eq!(projection.display_to_raw(chip.end - 1), link.range.end);
        assert_eq!(
            projection.previous_boundary(link.range.end),
            Some(link.range.start)
        );
        assert_eq!(
            projection.next_boundary(link.range.start),
            Some(link.range.end)
        );
        assert_eq!(
            projection.normalize_range(link.range.start + 2..link.range.end - 2),
            link.range
        );
    }

    #[test]
    fn sent_mention_display_projects_chips_for_the_transcript() {
        let raw = format!(
            "check {} and {}",
            local_file_link("src/composer.rs", false),
            local_file_link("src/components", true)
        );
        let (display, spans) = sent_mention_display(&raw).expect("mentions project");
        assert!(!display.contains(FILE_MENTION_SCHEME));
        assert!(display.contains("composer.rs"));
        assert!(display.contains("components"));
        assert_eq!(spans.len(), 2);
        assert_eq!(
            &display[spans[0].range.clone()],
            format!("{MENTION_SIDE_PAD}{CHIP_ICON_SLOT}composer.rs{CHIP_TRAILING_PAD}")
        );
        assert_eq!(spans[0].kind, ChipKind::File);
        assert_eq!(spans[1].kind, ChipKind::Directory);
        assert_eq!(spans[0].path.as_ref(), "src/composer.rs");
        assert_eq!(spans[1].path.as_ref(), "src/components/");
    }

    #[test]
    fn chip_pad_ranges_cover_only_the_padding() {
        let raw = format!(
            "open {} now",
            space_proto::attachment_mentions::attachment_mention_link(1, None)
        );
        let (display, spans) = sent_mention_display(&raw).expect("image chip projects");
        let [lead, trail] = chip_pad_ranges(&spans[0].range);
        assert_eq!(
            &display[lead.clone()],
            format!("{MENTION_SIDE_PAD}{CHIP_ICON_SLOT}")
        );
        assert_eq!(&display[trail.clone()], CHIP_TRAILING_PAD);
        assert_eq!(&display[lead.end..trail.start], "Image\u{a0}1");
    }

    #[gpui::test]
    fn composer_chip_padding_is_shaped_in_geist(cx: &mut gpui::TestAppContext) {
        with_composer_input(cx, |input, window, cx| {
            let raw = format!("open {} now", local_file_link("src/composer.rs", false));
            input.set_text(&raw, cx);
            let mut style = window.text_style();
            style.font_family = "Geist Mono".into();
            input.layout_text(px(600.0), &style, window, cx);
            let (_, chip) = input.projection.mentions[0].clone();
            let pads = chip_pad_ranges(&chip);
            let mut at = 0;
            let mut pinned = 0;
            for run in &input.last_runs {
                let range = at..at + run.len;
                at = range.end;
                if pads.iter().any(|pad| pad.contains(&range.start)) {
                    assert_eq!(run.font.family.as_ref(), CHIP_PAD_FAMILY, "{range:?}");
                    assert!(pads.iter().any(|pad| pad.end >= range.end), "{range:?}");
                    pinned += run.len;
                } else {
                    assert_eq!(run.font.family.as_ref(), "Geist Mono", "{range:?}");
                }
            }
            assert_eq!(pinned, pads.iter().map(|pad| pad.len()).sum::<usize>());
        });
    }

    #[test]
    fn queue_chip_overrides_are_the_padding_in_order() {
        let raw = format!(
            "{} then {}",
            local_file_link("a.rs", false),
            space_proto::attachment_mentions::attachment_mention_link(1, None),
        );
        let (_, spans) = sent_mention_display(&raw).expect("chips project");
        let overrides = chip_pad_overrides(&spans);
        let expected: Vec<_> = spans
            .iter()
            .flat_map(|span| chip_pad_ranges(&span.range))
            .collect();
        assert_eq!(overrides, expected);
        assert!(
            overrides
                .windows(2)
                .all(|pair| pair[0].end <= pair[1].start)
        );
    }

    #[test]
    fn chip_centering_follows_the_label_face() {
        let center = |ascent: f32, descent: f32, cap: f32| {
            let em = |units: f32| units / 1000.0 * 14.0;
            label_center_offset(100.0, 22.0, em(ascent), em(descent), em(cap), 1.0)
        };

        assert_eq!(center(1005.0, 295.0, 710.0), 0.0);

        assert_eq!(center(1005.0, 295.0, 560.0), 1.0);

        assert_eq!(center(1200.0, 295.0, 710.0), 1.0);

        assert_eq!(center(1005.0, 295.0, 0.0), 0.0);

        assert_eq!(
            label_center_offset(100.0, 22.0, 14.966, 4.13, 10.0, 1.0),
            0.0
        );
        assert_eq!(
            label_center_offset(100.2, 22.0, 14.966, 4.13, 10.0, 1.0),
            1.0
        );
    }

    #[test]
    fn chat_mentions_show_as_chat_chips_with_their_title() {
        let link =
            space_proto::chat_mentions::chat_mention_link("0fd51606", "Brief Hello").unwrap();
        let raw = format!("compare {link} and {link}");
        let (display, spans) = sent_mention_display(&raw).expect("chat chips");
        assert_eq!(spans.len(), 2);
        for span in &spans {
            assert_eq!(span.kind, ChipKind::Chat);
            assert_eq!(span.path.as_ref(), "0fd51606");
            assert!(display[span.range.clone()].contains("Brief\u{00A0}Hello"));
        }

        let other = space_proto::chat_mentions::chat_mention_link("a2c4", "Brief Hello").unwrap();
        let (display, spans) = sent_mention_display(&format!("{link} {other}")).unwrap();
        assert!(
            spans
                .iter()
                .all(|span| display[span.range.clone()].contains("Brief"))
        );
        assert!(!display.contains("a2c4"));
    }

    #[test]
    fn sent_mention_display_leaves_plain_prompts_untouched() {
        assert_eq!(sent_mention_display("fix the composer"), None);
        assert_eq!(
            sent_mention_display("what is a space-file: link?"),
            None,
            "scheme substring without a valid mention link"
        );
        assert_eq!(
            sent_mention_display("[a.rs](space-file:../a.rs)"),
            None,
            "a hostile path never becomes a chip in the transcript either"
        );
    }

    fn question(id: &str, options: &[&str], multi: bool) -> UserInputQuestion {
        UserInputQuestion {
            id: id.into(),
            header: "Header".into(),
            question: format!("Question {id}"),
            options: options.iter().map(|s| s.to_string()).collect(),
            prefill: None,
            multiline: false,
            multi_select: multi,
        }
    }

    #[test]
    fn flip_decision() {
        assert!(!composer_flip(false, 150.0, 300.0, false, false));

        assert!(composer_flip(false, 320.0, 300.0, false, false));

        assert!(composer_flip(false, 10.0, 300.0, true, false));
        assert!(composer_flip(true, 10.0, 300.0, true, true));

        assert!(composer_flip(false, 10.0, 199.0, false, false));
        assert!(!composer_flip(false, 10.0, 200.0, false, false));
    }

    #[test]
    fn flip_hysteresis_band_prevents_oscillation() {
        let cap = 300.0;

        assert!(composer_flip(false, cap + 1.0, cap, false, false));

        assert!(composer_flip(true, cap + 1.0, cap, false, false));

        let in_band = cap - COLLAPSE_HYSTERESIS + 1.0;
        assert!(!composer_flip(false, in_band, cap, false, false));
        assert!(composer_flip(true, in_band, cap, false, false));

        assert!(!composer_flip(
            true,
            cap - COLLAPSE_HYSTERESIS - 1.0,
            cap,
            false,
            false
        ));
    }

    #[test]
    fn resize_expands_live_but_defers_collapse() {
        assert!(composer_flip(false, 500.0, 300.0, false, true));
        assert!(composer_flip(false, 10.0, 150.0, false, true));

        assert!(composer_flip(true, 0.0, 300.0, false, true));

        assert!(composer_flip(false, 500.0, 300.0, false, false));
        assert!(!composer_flip(true, 0.0, 300.0, false, false));
        assert!(composer_flip(false, 10.0, 150.0, false, false));
    }

    #[test]
    fn caret_blink_phase() {
        assert!(caret_visible(0));
        assert!(caret_visible(CARET_BLINK_MS - 1));

        assert!(!caret_visible(CARET_BLINK_MS));
        assert!(!caret_visible(2 * CARET_BLINK_MS - 1));
        assert!(caret_visible(2 * CARET_BLINK_MS));
    }

    #[test]
    fn auto_grow_math() {
        assert_eq!(COMPOSER_MIN_HEIGHT, 120.0);
        assert_eq!(COMPOSER_MAX_HEIGHT, 304.0);

        assert_eq!(
            composer_total_height(input_content_height(1)),
            COMPOSER_MIN_HEIGHT
        );

        let h4 = composer_total_height(input_content_height(4));
        assert_eq!(
            h4,
            4.0 * INPUT_LINE_HEIGHT + TEXTAREA_PAD_V + ACTIONS_ROW_HEIGHT + PILL_BORDER_V
        );

        assert_eq!(
            composer_total_height(input_content_height(100)),
            COMPOSER_MAX_HEIGHT
        );

        assert_eq!(input_content_height(0), INPUT_LINE_HEIGHT);
    }

    #[test]
    fn appshot_strip_height_tracks_cards() {
        assert_eq!(appshot_strip_height(0), 0.0);
        assert_eq!(appshot_strip_height(1), STRIP_PAD_TOP + APPSHOT_TILE_HEIGHT);
        assert_eq!(appshot_strip_height(2), appshot_strip_height(1));
    }

    #[test]
    fn appshot_images_share_height_and_adapt_width_without_losing_aspect_ratio() {
        let landscape = appshot_contained_size(Some((1600, 900)), 320.0);
        assert!((landscape.0 - 234.66667).abs() < 0.01);
        assert_eq!(landscape.1, APPSHOT_IMAGE_MAX_HEIGHT);
        let portrait = appshot_contained_size(Some((900, 1600)), 320.0);
        assert!((portrait.0 - 74.25).abs() < 0.01);
        assert_eq!(portrait.1, landscape.1);
        assert_eq!(
            appshot_contained_size(Some((1000, 1000)), 320.0),
            (132.0, 132.0)
        );

        let narrow = appshot_contained_size(Some((1600, 900)), 160.0);
        assert_eq!(narrow, (160.0, 90.0));
        assert_eq!(
            appshot_contained_size(Some((4000, 1000)), 900.0),
            (320.0, 80.0)
        );
        let fallback = appshot_contained_size(None, 320.0);
        assert!((fallback.0 - 211.2).abs() < 0.01);
        assert_eq!(fallback.1, 132.0);
    }

    #[test]
    fn input_wheel_scroll_uses_gpui_direction_and_clamps() {
        assert_eq!(input_scroll_offset(40.0, 20.0, 200.0, 100.0), 20.0);
        assert_eq!(input_scroll_offset(40.0, -30.0, 200.0, 100.0), 70.0);

        assert_eq!(input_scroll_offset(10.0, 50.0, 200.0, 100.0), 0.0);
        assert_eq!(input_scroll_offset(90.0, -50.0, 200.0, 100.0), 100.0);

        assert_eq!(input_scroll_offset(20.0, -50.0, 80.0, 100.0), 0.0);
    }

    #[test]
    fn input_scroll_reveals_only_when_caret_leaves_viewport() {
        assert_eq!(
            input_scroll_offset_for_cursor(40.0, 60.0, 20.0, 300.0, 100.0, None),
            40.0
        );

        assert_eq!(
            input_scroll_offset_for_cursor(80.0, 30.0, 20.0, 300.0, 100.0, None),
            30.0
        );
        assert_eq!(
            input_scroll_offset_for_cursor(20.0, 130.0, 20.0, 300.0, 100.0, None),
            50.0
        );

        assert_eq!(
            input_scroll_offset_for_cursor(0.0, 290.0, 20.0, 300.0, 100.0, None),
            200.0
        );
    }

    #[test]
    fn input_drag_autoscroll_is_edge_proportional_and_capped() {
        let top = 100.0;
        let bottom = 300.0;
        let line = INPUT_LINE_HEIGHT;
        assert_eq!(input_drag_scroll_delta(200.0, top, bottom, line), 0.0);
        assert_eq!(input_drag_scroll_delta(90.0, top, bottom, line), -2.0);
        assert_eq!(input_drag_scroll_delta(315.0, top, bottom, line), 3.0);
        assert_eq!(input_drag_scroll_delta(-100.0, top, bottom, line), -line);
        assert_eq!(input_drag_scroll_delta(500.0, top, bottom, line), line);
    }

    const ALMOST: f32 = 179.0;

    #[test]
    fn flip_morph_starts_once_per_committed_flip() {
        assert_eq!(flip_morph_step(None, false, 49.0, 0.0, false, false), None);

        let m = flip_morph_step(None, true, 49.0, 100.0, false, false).unwrap();
        assert_eq!(m.from, 49.0);
        assert_eq!(m.start_ms, 100.0);

        assert_eq!(
            flip_morph_step(Some(m), false, 80.0, 150.0, false, false),
            Some(m)
        );

        assert_eq!(
            flip_morph_step(Some(m), false, 124.0, 100.0 + ALMOST, false, false),
            Some(m)
        );
        assert_eq!(
            flip_morph_step(Some(m), false, 124.0, 300.0, false, false),
            None
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn resolved_layout_does_not_keep_notifying_on_repaint() {
        use std::cell::Cell;
        gpui_platform::headless().run(|cx| {
            cx.set_global(Theme::dark());
            let handle = cx.open_window(gpui::WindowOptions::default(), |_, cx| {
                cx.new(|cx| {
                    let mut input = ComposerInput::new("Draft", cx);
                    input.set_text("A long line whose wrapping differs between provisional and resolved widths.\n".repeat(100), cx);
                    input
                })
            }).unwrap();
            let changes = Rc::new(Cell::new(0));
            let observed = changes.clone();
            let subscription = cx.subscribe(&handle.entity(cx).unwrap(), move |_, event, _| {
                if matches!(event, ComposerInputEvent::ViewportChanged) {
                    observed.set(observed.get() + 1);
                }
            });
            cx.spawn(async move |cx| {
                let _subscription = subscription;
                cx.update(|cx| {
                    handle.update(cx, |input, _, _| input.last_notified_layout = None).unwrap();
                    cx.update_window(handle.into(), |_, window, cx| { window.refresh(); let _ = window.draw(cx); }).unwrap();
                });
                let settled = changes.get();
                assert!(settled > 0, "the first resolved layout must be published");
                for _ in 0..30 {
                    cx.update(|cx| {
                        cx.update_window(handle.into(), |_, window, cx| { window.refresh(); let _ = window.draw(cx); }).unwrap();
                    });
                }
                assert_eq!(changes.get(), settled, "unchanged draws must not schedule more layout");
                cx.update(|cx| cx.quit());
            }).detach();
        });
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn single_line_address_reveals_caret_and_maps_scrolled_pointer() {
        gpui_platform::headless().run(|cx| {
            cx.set_global(Theme::dark());
            let handle = cx
                .open_window(gpui::WindowOptions::default(), |_, cx| {
                    cx.new(|cx| {
                        ComposerInput::new("Address", cx)
                            .with_single_line()
                            .with_text_metrics(11.0, 16.0)
                    })
                })
                .unwrap();
            handle
                .update(cx, |input, window, cx| {
                    let style = window.text_style();
                    input.set_text(
                        "http://device.a-very-long-project-name.localhost:7331/path",
                        cx,
                    );
                    input.layout_text(px(100.0), &style, window, cx);
                    assert_eq!(input.content_height, 16.0, "long hostnames must not wrap");
                    input.clamp_scroll(16.0);
                    assert!(input.scroll_left > 0.0);
                    let bounds = Bounds::new(point(px(10.0), px(20.0)), size(px(100.0), px(16.0)));
                    input.last_bounds = Some(bounds);
                    let caret = input
                        .bounds_for_range(
                            input.content.len()..input.content.len(),
                            bounds,
                            window,
                            cx,
                        )
                        .unwrap();
                    assert!(caret.left() >= bounds.left() && caret.right() <= bounds.right());
                    assert_eq!(
                        input.index_for_mouse_position(caret.origin),
                        input.content.len()
                    );
                    input.selected_range = 0..0;
                    input.clamp_scroll(16.0);
                    assert_eq!(input.scroll_left, 0.0, "Home must reveal the URL start");
                    input.replace_text_in_range(None, "one\r\ntwo", window, cx);
                    assert!(!input.content.contains(['\r', '\n']));
                    input.set_text("short", cx);
                    input.layout_text(px(100.0), &style, window, cx);
                    input.clamp_scroll(16.0);
                    assert_eq!(
                        input.scroll_left, 0.0,
                        "short replacement must reset scrolling"
                    );
                })
                .unwrap();
            cx.spawn(async move |cx| {
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn layout_cache_reuses_resize_frames_and_invalidates_text_inputs() {
        gpui_platform::headless().run(|cx| {
            cx.set_global(Theme::dark());
            let handle = cx
                .open_window(gpui::WindowOptions::default(), |_, cx| {
                    cx.new(|cx| ComposerInput::new("Draft", cx))
                })
                .unwrap();
            handle
                .update(cx, |input, window, cx| {
                    input.layout_rebuilds = 0;
                    let mut style = window.text_style();
                    style.font_size = px(INPUT_TEXT_SIZE).into();
                    input.set_text(
                        "A wrapped draft with enough text to measure.\n".repeat(100),
                        cx,
                    );
                    input.layout_text(px(400.0), &style, window, cx);
                    assert_eq!(input.layout_rebuilds, 1);
                    let height = input.content_height;
                    for frame in 0..120 {
                        input.viewport_height = Some(40.0 + frame as f32);
                        input.scroll_top = frame as f32;
                        input.selected_range = 2..8;
                        assert_eq!(input.layout_text(px(400.0), &style, window, cx), height);
                    }
                    assert_eq!(
                        input.layout_rebuilds, 1,
                        "resize/scroll/selection must reuse shaping"
                    );
                    input.set_text("Edited draft", cx);
                    input.layout_text(px(400.0), &style, window, cx);
                    assert_eq!(input.layout_rebuilds, 2);
                    input.layout_text(px(200.0), &style, window, cx);
                    assert_eq!(input.layout_rebuilds, 3, "width changes must rewrap");
                    style.font_size = px(18.0).into();
                    input.layout_text(px(200.0), &style, window, cx);
                    assert_eq!(input.layout_rebuilds, 4);
                    input.marked_range = Some(0..2);
                    input.layout_text(px(200.0), &style, window, cx);
                    assert_eq!(
                        input.layout_rebuilds, 5,
                        "IME marking must repaint decoration"
                    );
                    input.unmark_text(window, cx);
                    input.layout_text(px(200.0), &style, window, cx);
                    assert_eq!(input.layout_rebuilds, 6, "IME unmark must also invalidate");
                    input.set_text("", cx);
                    input.layout_text(px(200.0), &style, window, cx);
                    input.set_placeholder("New placeholder", cx);
                    input.layout_text(px(200.0), &style, window, cx);
                    assert_eq!(input.layout_rebuilds, 8);
                    style.color = gpui::rgb(0xff0000).into();
                    input.layout_text(px(200.0), &style, window, cx);
                    assert_eq!(input.layout_rebuilds, 9);
                    input.enable_mentions();
                    input.layout_text(px(200.0), &style, window, cx);
                    assert_eq!(input.layout_rebuilds, 10);
                    cx.set_global(Theme::light());
                    input.layout_text(px(200.0), &style, window, cx);
                    assert_eq!(input.layout_rebuilds, 11, "mention colors follow the theme");
                })
                .unwrap();
            cx.spawn(async move |cx| {
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }

    #[test]
    fn resize_reveals_only_complete_rows() {
        for visible in [0.0, 5.0, 22.0, 22.75, 30.0, 45.5, 70.0, 150.0] {
            let height = input_reveal_height(visible, 0.0, INPUT_LINE_HEIGHT, true);
            assert!(height <= visible);
            assert_eq!(height % INPUT_LINE_HEIGHT, 0.0);
        }

        assert_eq!(input_reveal_height(39.0, 7.0, 20.0, true), 33.0);

        assert_eq!(input_reveal_height(39.0, 7.0, 20.0, false), 39.0);
        assert_eq!(input_reveal_height(100.0, 0.0, 20.0, true), 100.0);
    }

    #[test]
    fn resize_keeps_text_anchored_to_the_input_origin() {
        for visible in [0.0, 22.75, 60.0, 110.0, 159.25] {
            assert_eq!(
                input_scroll_offset_for_cursor(0.0, 136.5, 22.75, 159.25, visible, Some(159.25),),
                0.0
            );
        }

        for visible in [30.0, 100.0, 180.0, 240.0] {
            assert_eq!(
                input_scroll_offset_for_cursor(160.0, 377.25, 22.75, 400.0, visible, Some(240.0),),
                160.0
            );
        }

        assert_eq!(
            input_scroll_offset_for_cursor(160.0, 77.25, 22.75, 100.0, 240.0, Some(100.0),),
            0.0
        );
    }

    #[test]
    fn scroll_fade_ignores_temporary_resize_overflow() {
        for visible_height in [0.0, 20.0, 60.0, 100.0, 160.0] {
            let scroll = input_max_scroll(160.0, visible_height);
            assert_eq!(
                input_overflow_edges(160.0, 160.0, visible_height, scroll),
                (false, false)
            );
        }

        assert_eq!(
            input_overflow_edges(100.0, 100.0, 240.0, 80.0),
            (false, false)
        );
    }

    #[test]
    fn scroll_fade_tracks_real_overflow_edges() {
        for (scroll, top, bottom) in [(0.0, false, true), (80.0, true, true), (160.0, true, false)]
        {
            assert_eq!(
                input_overflow_edges(400.0, 240.0, 240.0, scroll),
                (top, bottom)
            );
        }
    }

    #[test]
    fn content_resize_retargets_from_visible_height_and_settles() {
        let start = composer_total_height(input_content_height(3));
        let target = composer_total_height(input_content_height(6));
        let grow = flip_morph_step(None, true, start, 0.0, false, false).unwrap();
        let visible = grow.height(target, 60.0);
        assert!(visible > start && visible < target);

        let shrink = flip_morph_step(Some(grow), true, visible, 60.0, false, false).unwrap();
        assert_eq!(shrink.height(start, 60.0), visible);
        assert!(shrink.height(start, 120.0) < visible);
        assert_eq!(shrink.height(start, 240.0), start);
        assert_eq!(
            flip_morph_step(Some(shrink), false, start, 240.0, false, false),
            None
        );

        assert_eq!(
            flip_morph_step(Some(grow), false, visible, 60.0, true, false),
            None
        );
    }

    #[test]
    fn flip_morph_height_ramps_monotonically_to_target() {
        let m = FlipMorph {
            from: 49.0,
            start_ms: 0.0,
            spec: motion::COLLAPSE,
        };

        let mut prev = m.height(124.0, 0.0);
        assert_eq!(prev, 49.0);

        for step in 1..=18 {
            let h = m.height(124.0, step as f32 * 10.0);
            assert!(h >= prev, "height regressed at {step}: {h} < {prev}");
            prev = h;
        }

        assert_eq!(m.height(124.0, 180.0), 124.0);
        assert!(m.done(180.0));
        assert_eq!(m.height(124.0, 500.0), 124.0);

        assert!(m.height(124.0, 90.0) > 49.0);
        let down = FlipMorph {
            from: 124.0,
            start_ms: 0.0,
            spec: motion::COLLAPSE,
        };
        assert!(down.height(49.0, 90.0) < 124.0);
        assert!(down.height(49.0, 90.0) > 49.0);
    }

    #[test]
    fn flip_morph_reverse_hands_off_from_current_height() {
        let m = FlipMorph {
            from: 49.0,
            start_ms: 0.0,
            spec: motion::COLLAPSE,
        };
        let mid = m.height(124.0, 90.0);
        assert!(mid > 49.0 && mid < 124.0);

        let rev = flip_morph_step(Some(m), true, mid, 90.0, false, false).unwrap();
        assert_eq!(rev.from, mid);
        assert_eq!(rev.height(49.0, 90.0), mid);
    }

    #[test]
    fn flip_morph_snaps_for_reduced_motion_and_first_paint() {
        assert_eq!(flip_morph_step(None, true, 49.0, 0.0, true, false), None);

        assert_eq!(flip_morph_step(None, true, 0.0, 0.0, false, false), None);
    }

    #[test]
    fn route_change_never_arms_the_morph() {
        assert_eq!(flip_morph_step(None, true, 49.0, 0.0, false, true), None);

        let m = FlipMorph {
            from: 49.0,
            start_ms: 0.0,
            spec: motion::COLLAPSE,
        };
        assert_eq!(
            flip_morph_step(Some(m), false, 80.0, 50.0, false, true),
            None
        );
        assert_eq!(
            flip_morph_step(Some(m), true, 80.0, 50.0, false, true),
            None
        );

        let armed = flip_morph_step(None, true, 49.0, 300.0, false, false).unwrap();
        assert_eq!(armed.from, 49.0);
    }

    #[test]
    fn morph_anchoring_holds_controls_and_glides_text() {
        assert_eq!(morph_cluster_dy(1.0), 0.0);
        assert_eq!(morph_text_pad(1.0), 16.0);
        assert_eq!(collapse_text_glide(124.0, 1.0), 0.0);

        assert_eq!(morph_text_pad(0.0), 12.0);
        assert_eq!(morph_cluster_dy(0.0), CLUSTER_Y_DELTA);

        assert_eq!(collapse_text_glide(124.0, 0.0), 71.0);

        let mut prev = collapse_text_glide(124.0, 0.0);
        for step in 1..=10 {
            let g = collapse_text_glide(124.0, step as f32 / 10.0);
            assert!(g <= prev, "glide regressed at {step}");
            prev = g;
        }

        assert_eq!(collapse_text_glide(50.0, 0.0), 0.0);
    }

    #[test]
    fn cluster_inset_glides_between_the_source_endpoints() {
        assert_eq!(ACTION_UTILITY_GAP, 2.0);
        assert_eq!(ACTION_PRIMARY_GAP, Theme::SPACE_SM);
        assert!(ACTION_UTILITY_GAP < ACTION_PRIMARY_GAP);

        assert_eq!(morph_cluster_inset(true, 0.0), 8.0);
        assert_eq!(morph_cluster_inset(true, 1.0), 12.0);
        assert_eq!(morph_cluster_inset(false, 0.0), 12.0);
        assert_eq!(morph_cluster_inset(false, 1.0), 8.0);

        let mut prev = morph_cluster_inset(true, 0.0);
        for step in 1..=10 {
            let v = morph_cluster_inset(true, step as f32 / 10.0);
            assert!(v >= prev && v <= 8.0 + CLUSTER_X_DELTA);
            prev = v;
        }
    }

    #[test]
    fn flip_morph_tracks_live_target_and_drives_fade() {
        let m = FlipMorph {
            from: 49.0,
            start_ms: 0.0,
            spec: motion::COLLAPSE,
        };

        assert!(m.height(159.0, 90.0) > m.height(124.0, 90.0));

        assert_eq!(m.progress(0.0), 0.0);
        assert_eq!(m.progress(180.0), 1.0);
        let mid = m.progress(90.0);
        assert!(mid > 0.0 && mid < 1.0);
    }

    #[test]
    fn new_thread_route_changes_use_the_coordinated_timeline() {
        let m = FlipMorph::new_thread_transition(124.0, 0.0);
        assert_eq!(m.spec, motion::NEW_THREAD_TRANSITION);
        assert_eq!(m.height(49.0, 0.0), 124.0);
        assert!(m.height(49.0, 250.0) < 124.0);
        assert!(m.height(49.0, 250.0) > 49.0);
        assert_eq!(m.height(49.0, 420.0), 49.0);
        let reverse = FlipMorph::new_thread_transition(49.0, 0.0);
        assert_eq!(reverse.height(124.0, 0.0), 49.0);
        assert_eq!(reverse.height(124.0, 420.0), 124.0);
    }

    #[test]
    fn new_thread_selectors_restore_the_compact_floating_row() {
        assert_eq!(NEW_THREAD_SELECTOR_ROW_HEIGHT, 20.0);
        assert_eq!(SESSION_FOOTER_HEIGHT, 24.0);
    }

    #[test]
    fn route_chrome_crossfade_never_duplicates_picker_controls() {
        assert_eq!(route_chrome_opacities(1.0), (1.0, 0.0));
        assert_eq!(route_chrome_opacities(0.5), (0.0, 0.0));
        assert_eq!(route_chrome_opacities(0.0), (0.0, 1.0));
        for step in 0..=20 {
            let (new_thread, session) = route_chrome_opacities(step as f32 / 20.0);
            assert!(new_thread == 0.0 || session == 0.0);
        }
    }

    #[test]
    fn staged_comments_alone_are_content() {
        assert!(!composer_has_content("   ", 0, 0));
        assert!(composer_has_content("hi", 0, 0));
        assert!(composer_has_content("", 1, 0));
        assert!(composer_has_content("", 0, 1));
    }

    #[test]
    fn modified_submit_sends_content_and_activates_latest_queue_row_when_empty() {
        assert_eq!(
            modified_submit_target(composer_has_content("message", 0, 0)),
            ModifiedSubmitTarget::SubmitContent
        );
        assert_eq!(
            modified_submit_target(composer_has_content("", 1, 0)),
            ModifiedSubmitTarget::SubmitContent
        );
        assert_eq!(
            modified_submit_target(composer_has_content("", 0, 1)),
            ModifiedSubmitTarget::SubmitContent
        );
        assert_eq!(
            modified_submit_target(composer_has_content("  ", 0, 0)),
            ModifiedSubmitTarget::ActivateLatestQueued
        );
    }

    #[test]
    fn a_comment_only_stage_queues_during_a_live_run() {
        let live = true;
        let comment_only = composer_has_content("", 0, 2);
        assert_eq!(
            send_button_mode(live, comment_only),
            SendButtonMode::Queue,
            "comment-only submit must queue without interrupting the run"
        );

        assert_eq!(
            send_button_mode(live, composer_has_content("", 0, 0)),
            SendButtonMode::Stop
        );
    }

    #[test]
    fn send_button_morph() {
        assert_eq!(send_button_mode(false, false), SendButtonMode::Send);
        assert_eq!(send_button_mode(false, true), SendButtonMode::Send);
        assert_eq!(send_button_mode(true, true), SendButtonMode::Queue);
        assert_eq!(send_button_mode(true, false), SendButtonMode::Stop);
    }

    #[test]
    fn queued_submit_does_not_publish_an_optimistic_transcript_echo() {
        assert!(should_publish_optimistic_echo(false));
        assert!(!should_publish_optimistic_echo(true));
    }

    #[test]
    fn interrupt_tracking_is_idempotent_per_chat() {
        let mut pending = HashSet::new();
        assert!(begin_interrupt(&mut pending, "chat-a"));
        assert!(!begin_interrupt(&mut pending, "chat-a"));
        assert!(begin_interrupt(&mut pending, "chat-b"));
        assert_eq!(pending.len(), 2);
    }

    #[test]
    fn interrupt_tracking_releases_only_settled_chats() {
        let mut pending = HashSet::from(["chat-a".to_string(), "chat-b".to_string()]);
        retain_live_interrupts(&mut pending, |chat_id| chat_id == "chat-b");
        assert_eq!(pending, HashSet::from(["chat-b".to_string()]));
        assert!(begin_interrupt(&mut pending, "chat-a"));
    }

    #[test]
    fn interrupt_payload_keeps_the_captured_chat() {
        let params = interrupt_params("chat-a");
        assert_eq!(params["chatId"], "chat-a");
        assert_eq!(params["command"]["kind"], "interrupt");
    }

    #[test]
    fn escape_consumers_keep_completion_and_wizard_priority() {
        assert!(escape_dismisses_completion("escape", true));
        assert!(!escape_dismisses_completion("escape", false));
        assert!(!escape_dismisses_completion("enter", true));

        assert!(wizard_escape_goes_back("escape", false, false));
        assert!(wizard_escape_goes_back("escape", true, true));
        assert!(!wizard_escape_goes_back("escape", true, false));
        assert!(!wizard_escape_goes_back("enter", false, true));

        assert!(wizard_escape_dismisses(0, false, true));
        assert!(!wizard_escape_dismisses(0, true, true));
        assert!(!wizard_escape_dismisses(0, false, false));
        assert!(!wizard_escape_dismisses(1, false, true));
    }

    #[test]
    fn wizard_single_select_auto_advances_and_completes() {
        let mut w = Wizard::new(
            "req".into(),
            vec![
                question("q1", &["a", "b"], false),
                question("q2", &["x"], false),
            ],
        );
        assert_eq!(w.counter(), "1/2");
        assert_eq!(w.select(1), WizardStep::AutoAdvance);
        assert!(w.is_picked(1));
        assert_eq!(w.advance(), WizardStep::Stay);
        assert_eq!(w.counter(), "2/2");
        assert_eq!(w.select(0), WizardStep::AutoAdvance);
        let WizardStep::Done(answers) = w.advance() else {
            panic!("expected Done")
        };
        assert_eq!(answers.len(), 2);
        assert_eq!(answers[0].labels, vec!["b"]);
        assert_eq!(answers[1].labels, vec!["x"]);
    }

    #[test]
    fn wizard_multi_select_toggles_and_stays() {
        let mut w = Wizard::new("req".into(), vec![question("q", &["a", "b", "c"], true)]);
        assert_eq!(w.select(0), WizardStep::Stay);
        assert_eq!(w.select(2), WizardStep::Stay);
        assert!(w.is_picked(0) && w.is_picked(2));

        assert_eq!(w.select(0), WizardStep::Stay);
        assert!(!w.is_picked(0));
        let WizardStep::Done(answers) = w.advance() else {
            panic!()
        };
        assert_eq!(answers[0].labels, vec!["c"]);
    }

    #[test]
    fn wizard_editor_preserves_prefill_whitespace_and_empty_edits() {
        let mut q = question("editor", &[], false);
        q.multiline = true;
        q.prefill = Some("  first\nsecond\n".into());
        let mut w = Wizard::new("req".into(), vec![q]);
        assert_eq!(w.answers()[0].labels, vec!["  first\nsecond\n"]);
        w.set_typed(String::new());
        assert_eq!(w.answers()[0].labels, vec![""]);
    }

    #[test]
    fn wizard_number_keys_and_bounds() {
        let mut w = Wizard::new("req".into(), vec![question("q", &["a", "b"], false)]);
        assert_eq!(w.press_number(9), WizardStep::Stay, "out of range ignored");
        assert_eq!(w.press_number(0), WizardStep::Stay);
        assert_eq!(w.press_number(2), WizardStep::AutoAdvance);
        assert!(w.is_picked(1));
        assert_eq!(w.select(5), WizardStep::Stay, "bad option ix ignored");
    }

    #[test]
    fn wizard_typed_answer_overrides_and_back_pages() {
        let mut w = Wizard::new(
            "req".into(),
            vec![
                question("q1", &["a"], false),
                question("q2", &["x", "y"], false),
            ],
        );
        w.select(0);
        w.advance();
        assert_eq!(w.page, 1);
        assert!(w.back());
        assert_eq!(w.page, 0);
        assert!(!w.back(), "already at first page");
        w.advance();
        w.set_typed("  custom answer  ".into());
        let WizardStep::Done(answers) = w.advance() else {
            panic!()
        };
        assert_eq!(answers[0].labels, vec!["a"]);
        assert_eq!(
            answers[1].labels,
            vec!["custom answer"],
            "typed overrides picked, trimmed"
        );
    }

    #[gpui::test]
    fn composition_drops_and_atomic_chip_edits_preserve_rich_draft_history(
        cx: &mut gpui::TestAppContext,
    ) {
        fn assert_ranges(input: &ComposerInput) {
            for range in std::iter::once(&input.selected_range).chain(input.marked_range.iter()) {
                assert!(range.start <= range.end && range.end <= input.content.len());
                assert!(input.content.is_char_boundary(range.start));
                assert!(input.content.is_char_boundary(range.end));
            }
            for (chip, display) in &input.projection.mentions {
                assert!(input.content.get(chip.range.clone()).is_some());
                assert!(input.projection.display.get(display.clone()).is_some());
            }
        }
        with_composer_input(cx, |input, window, cx| {
            let chip = local_file_link("src/café.rs", false);
            let raw = format!("**bold** e\u{301} 👨‍👩‍👧‍👦 {chip}\n`{chip}`\nactive ");
            input.set_text(&raw, cx);
            assert_eq!(input.projection.mentions.len(), 1);
            input.replace_and_mark_text_in_range(None, "かな", Some(0..1), window, cx);
            let composed = input.text().to_owned();
            let selection = input.selected_range.clone();
            let marked = input.marked_range.clone();
            let history = input.undo_stack.len();
            assert!(!input.insert_dropped_mention("src/dropped.rs", false, cx));
            assert_eq!(input.text(), composed);
            assert_eq!(input.selected_range, selection);
            assert_eq!(input.marked_range, marked);
            assert_eq!(input.undo_stack.len(), history);
            assert_ranges(input);
            input.replace_and_mark_text_in_range(None, "かんじ", Some(1..2), window, cx);
            assert_eq!(&input.content[input.selected_range.clone()], "ん");
            assert_ranges(input);
            input.replace_text_in_range(None, "漢字", window, cx);
            let committed = format!("{raw}漢字");
            assert_eq!(input.text(), committed);
            assert!(input.marked_range.is_none());
            assert_ranges(input);
            input.undo(&Undo, window, cx);
            assert_eq!(input.text(), raw);
            input.redo(&Redo, window, cx);
            assert_eq!(input.text(), committed);
            assert_ranges(input);
            let link = input.projection.mentions[0].0.range.clone();
            let partial = input.range_to_utf16(&(link.start + 1..link.end - 1));
            input.replace_text_in_range(Some(partial), "🦀", window, cx);
            assert!(input.projection.mentions.is_empty());
            assert!(input.text().contains(&format!("`{chip}`")));
            assert_ranges(input);
            input.undo(&Undo, window, cx);
            assert_eq!(input.text(), committed);
            assert_eq!(input.projection.mentions.len(), 1);
            input.move_to(input.content.len(), cx);
            assert!(input.insert_dropped_mention("src/dropped.rs", false, cx));
            assert_eq!(input.projection.mentions.len(), 2);
            assert_ranges(input);
            input.undo(&Undo, window, cx);
            assert_eq!(input.text(), committed);
            assert_ranges(input);
        });
    }

    #[gpui::test]
    fn wizard_restores_displaced_draft_after_submit_navigation_and_timeout(
        cx: &mut gpui::TestAppContext,
    ) {
        let state = cx.new(|_| AppState::new());
        let composer = cx.new(|cx| Composer::new(state.clone(), cx));
        let transcript = |id: &str, resolved: bool| {
            let mut q = question("editor", &[], false);
            q.prefill = Some("  initial\ntext\n".into());
            q.multiline = true;
            vec![SessionMessageEntry {
                id: "assistant".into(),
                role: MessageRole::Assistant,
                parts: vec![MessagePart::Input {
                    id: "input".into(),
                    request_id: id.into(),
                    questions: vec![q],
                    resolved,
                    answers: None,
                }],
                created_at: 0,
                device_id: "device".into(),
                status: Some(space_doc::MessageStatus::Streaming),
                continuation_of: None,
                duration_ms: None,
            }]
        };
        state.update(cx, |s, _| s.selected_chat = Some("a".into()));
        composer.update(cx, |c, cx| {
            c.on_state_changed(cx);
            c.input
                .update(cx, |i, cx| i.set_text("ordinary draft a", cx));
        });
        state.update(cx, |s, _| s.transcript = transcript("submit", false));
        composer.update(cx, |c, cx| {
            c.on_state_changed(cx);
            assert_eq!(c.input.read(cx).text(), "  initial\ntext\n");
            c.input.update(cx, |i, cx| i.set_text("answer", cx));
            c.wizard_advance(cx);
            assert_eq!(c.input.read(cx).text(), "ordinary draft a");
        });
        state.update(cx, |s, _| s.transcript = transcript("expires", false));
        composer.update(cx, |c, cx| {
            c.on_state_changed(cx);
            c.input.update(cx, |i, cx| i.set_text("partial answer", cx));
        });
        state.update(cx, |s, _| {
            s.selected_chat = Some("b".into());
            s.transcript.clear();
        });
        composer.update(cx, |c, cx| {
            c.on_state_changed(cx);
            assert!(c.input.read(cx).text().is_empty());
            c.input
                .update(cx, |i, cx| i.set_text("ordinary draft b", cx));
        });
        state.update(cx, |s, _| {
            s.selected_chat = Some("a".into());
            s.transcript = transcript("expires", false);
        });
        composer.update(cx, |c, cx| c.on_state_changed(cx));
        state.update(cx, |s, _| s.transcript = transcript("expires", true));
        composer.update(cx, |c, cx| {
            c.on_state_changed(cx);
            assert!(c.wizard.is_none());
            assert_eq!(c.input.read(cx).text(), "ordinary draft a");
            assert_eq!(
                c.drafts.get("b").map(String::as_str),
                Some("ordinary draft b")
            );
        });
    }

    #[gpui::test]
    fn closing_the_wizard_unanswered_retires_it_and_returns_the_draft(
        cx: &mut gpui::TestAppContext,
    ) {
        let state = cx.new(|_| AppState::new());
        let composer = cx.new(|cx| Composer::new(state.clone(), cx));
        state.update(cx, |s, _| s.selected_chat = Some("a".into()));
        composer.update(cx, |c, cx| {
            c.on_state_changed(cx);
            c.input.update(cx, |i, cx| i.set_text("draft", cx));
        });
        state.update(cx, |s, _| {
            s.transcript = vec![SessionMessageEntry {
                id: "assistant".into(),
                role: MessageRole::Assistant,
                parts: vec![MessagePart::Input {
                    id: "input".into(),
                    request_id: "r1".into(),
                    questions: vec![question("q", &["a", "b"], false)],
                    resolved: false,
                    answers: None,
                }],
                created_at: 0,
                device_id: "device".into(),
                status: Some(space_doc::MessageStatus::Streaming),
                continuation_of: None,
                duration_ms: None,
            }]
        });
        composer.update(cx, |c, cx| {
            c.on_state_changed(cx);
            assert!(c.wizard.is_some());
            c.wizard_dismiss(cx);
            assert!(c.wizard.is_none());
            assert_eq!(c.input.read(cx).text(), "draft");

            c.on_state_changed(cx);
            assert!(c.wizard.is_none());
        });
    }

    #[test]
    fn pending_input_detection() {
        use space_doc::MessageStatus;
        let input_part = MessagePart::Input {
            id: "in-r1".into(),
            request_id: "r1".into(),
            questions: vec![question("q", &["a"], false)],
            resolved: false,
            answers: None,
        };
        let entry = |status: Option<MessageStatus>, parts: Vec<MessagePart>| SessionMessageEntry {
            id: "m".into(),
            role: MessageRole::Assistant,
            parts,
            created_at: 0,
            device_id: "d".into(),
            status,
            continuation_of: None,
            duration_ms: None,
        };

        let t = vec![entry(
            Some(MessageStatus::Streaming),
            vec![input_part.clone()],
        )];
        assert_eq!(
            pending_input_request(&t).map(|(id, _)| id),
            Some("r1".into())
        );

        let t = vec![entry(
            Some(MessageStatus::Aborted),
            vec![input_part.clone()],
        )];
        assert_eq!(
            pending_input_request(&t).map(|(id, _)| id),
            Some("r1".into())
        );

        let t = vec![
            entry(Some(MessageStatus::Aborted), vec![input_part.clone()]),
            SessionMessageEntry {
                id: "m2".into(),
                role: MessageRole::Assistant,
                parts: vec![MessagePart::Text {
                    id: "t2".into(),
                    text: "moved on".into(),
                }],
                created_at: 2,
                device_id: "d".into(),
                status: Some(MessageStatus::Complete),
                continuation_of: None,
                duration_ms: None,
            },
        ];
        assert!(pending_input_request(&t).is_none());

        let resolved = MessagePart::Input {
            id: "in-r1".into(),
            request_id: "r1".into(),
            questions: vec![],
            resolved: true,
            answers: None,
        };
        let t = vec![entry(
            Some(MessageStatus::Streaming),
            vec![resolved.clone()],
        )];
        assert!(pending_input_request(&t).is_none());
        assert!(pending_input_request(&[]).is_none());

        let user_echo = SessionMessageEntry {
            id: "u2".into(),
            role: MessageRole::User,
            parts: vec![MessagePart::Text {
                id: "t".into(),
                text: "I answered".into(),
            }],
            created_at: 1,
            device_id: "d".into(),
            status: Some(MessageStatus::Complete),
            continuation_of: None,
            duration_ms: None,
        };
        let t = vec![
            entry(Some(MessageStatus::Streaming), vec![input_part.clone()]),
            user_echo,
        ];
        assert_eq!(
            pending_input_request(&t).map(|(id, _)| id),
            Some("r1".into()),
            "question survives entries appended behind the streaming entry"
        );

        assert!(!input_request_resolved(&t, "r1"));
        let t = vec![entry(Some(MessageStatus::Streaming), vec![resolved])];
        assert!(input_request_resolved(&t, "r1"));
        assert!(!input_request_resolved(&t, "other"));
    }

    #[test]
    fn link_notice_needs_intent_for_the_send_clause() {
        use crate::state::{ChatLink, LinkSync};
        let link = |sync| ChatLink { sync };
        let text = |link, intent, loader| {
            link_notice(link, intent, loader).map(|notice| notice.text.to_string())
        };
        let reconnecting = "Reconnecting — messages will send once the connection recovers.";

        let cases = [
            (link(LinkSync::Live), None, None),
            (link(LinkSync::Syncing { shown: false }), None, None),
            (
                link(LinkSync::Syncing { shown: true }),
                Some("Syncing…"),
                Some("Syncing…"),
            ),
            (
                link(LinkSync::Stalled),
                Some("Reconnecting…"),
                Some(reconnecting),
            ),
            (
                link(LinkSync::Reconnecting),
                Some("Reconnecting…"),
                Some(reconnecting),
            ),
            (
                link(LinkSync::Offline),
                Some("Offline"),
                Some("Offline — messages will send when you're back online."),
            ),
        ];
        for (link, idle, intent) in cases {
            assert_eq!(text(link, false, false).as_deref(), idle, "{link:?}");
            assert_eq!(
                text(link, true, false).as_deref(),
                intent,
                "{link:?} with intent"
            );

            assert_eq!(text(link, false, true), None, "{link:?} under the loader");
            let clause = intent.filter(|text| text.contains("will send"));
            assert_eq!(
                text(link, true, true).as_deref(),
                clause,
                "{link:?} with intent under the loader"
            );
        }

        let glyph = |link, intent| link_notice(link, intent, false).unwrap().glyph;
        assert_eq!(
            glyph(link(LinkSync::Offline), false),
            NoticeGlyph::WarningDot
        );
        assert_eq!(glyph(link(LinkSync::Stalled), true), NoticeGlyph::Spinner);
        assert_eq!(
            glyph(link(LinkSync::Syncing { shown: true }), false),
            NoticeGlyph::Spinner
        );

        assert!(link_notice(link(LinkSync::Live), true, false).is_none());
    }

    fn syncing_remote_chat(chat_id: &str, connected: bool) -> AppState {
        let mut state = AppState::new();
        state.local_device_id = Some("local".into());
        state.chats = vec![
            serde_json::from_value(serde_json::json!({
                "id": chat_id, "deviceId": "omarchy", "archived": false,
                "createdAt": chrono::Utc::now(),
            }))
            .unwrap(),
        ];
        state.selected_chat = Some(chat_id.into());
        state.apply_connectivity(space_proto::Connectivity {
            state: space_proto::ConnectivityState::Connected,
            chats: vec![space_proto::ChatConnectivity {
                chat_id: chat_id.into(),
                sync_state: space_proto::ChatSyncState::Connecting,
                connected,
                delivery_live: false,
                pending_pushes: 0,
            }],
            ..Default::default()
        });
        state
    }

    #[gpui::test]
    fn empty_composer_on_a_syncing_remote_chat_never_claims_an_outage(
        cx: &mut gpui::TestAppContext,
    ) {
        let now = chrono::Utc::now();
        let clock = crate::state::TestClock::start(now);

        let state = cx.new(|_| syncing_remote_chat("remote", false));
        let composer = cx.new(|cx| Composer::new(state.clone(), cx));
        let notice = |cx: &mut gpui::TestAppContext| {
            composer.read_with(cx, |composer, cx| {
                composer
                    .current_link_notice(cx)
                    .map(|notice| notice.text.to_string())
            })
        };
        assert_eq!(notice(cx), None, "a quick open never flashes a caption");
        clock.set(now + chrono::TimeDelta::seconds(10));
        assert_eq!(notice(cx).as_deref(), Some("Syncing…"));

        composer.update(cx, |composer, cx| {
            composer
                .input
                .update(cx, |input, cx| input.set_text("hello", cx))
        });
        assert_eq!(notice(cx).as_deref(), Some("Syncing…"));

        clock.set(now + chrono::TimeDelta::seconds(40));
        assert_eq!(
            notice(cx).as_deref(),
            Some("Reconnecting — messages will send once the connection recovers.")
        );
        composer.update(cx, |composer, cx| {
            composer
                .input
                .update(cx, |input, cx| input.set_text("", cx))
        });
        assert_eq!(notice(cx).as_deref(), Some("Reconnecting…"));
    }

    #[gpui::test]
    fn side_chat_composer_reads_its_own_link(cx: &mut gpui::TestAppContext) {
        let now = chrono::Utc::now();
        let clock = crate::state::TestClock::start(now);
        let parent = cx.new(|_| {
            let mut state = syncing_remote_chat("main", true);

            state.apply_connectivity(space_proto::Connectivity {
                state: space_proto::ConnectivityState::Connected,
                ..Default::default()
            });
            state
        });
        let chat: space_proto::Chat = serde_json::from_value(serde_json::json!({
            "id": "side", "parentChatId": "main", "deviceId": "omarchy",
            "archived": false, "createdAt": now,
        }))
        .unwrap();
        let side = cx.new(|cx| AppState::side_chat_state(&parent, chat, false, cx));
        side.update(cx, |state, _| {
            state.apply_connectivity(syncing_remote_chat("side", false).connectivity)
        });
        let main_composer = cx.new(|cx| Composer::new(parent.clone(), cx));
        let side_composer = cx.new(|cx| Composer::new(side.clone(), cx));
        clock.set(now + chrono::TimeDelta::seconds(10));
        let notice = |composer: &Entity<Composer>, cx: &mut gpui::TestAppContext| {
            composer.read_with(cx, |composer, cx| {
                composer
                    .current_link_notice(cx)
                    .map(|notice| notice.text.to_string())
            })
        };
        assert_eq!(notice(&side_composer, cx).as_deref(), Some("Syncing…"));
        assert_eq!(notice(&main_composer, cx), None);
    }
}

#[cfg(test)]
mod appshot_rebase_tests {
    use super::*;
    use gpui::{AppContext, TestAppContext};

    #[gpui::test]
    fn appshot_only_draft_counts_as_content_and_removal_clears_it(cx: &mut TestAppContext) {
        let state = cx.new(|_| AppState::new());
        let composer = cx.new(|cx| Composer::new(state, cx));
        composer.update(cx, |composer, cx| {
            let shot = appshots::tests::shot();
            composer.stage_appshot(shot.clone(), cx);
            assert!(composer_has_content(
                "",
                composer.staged().len() + composer.staged_appshots().len(),
                0
            ));
            composer.remove_appshot(&shot.id, cx);
            assert!(composer.staged_appshots().is_empty());
            assert!(!composer_has_content(
                "",
                composer.staged().len() + composer.staged_appshots().len(),
                0
            ));
        });
    }

    #[gpui::test]
    fn failed_send_restores_complete_appshots_without_duplicates(cx: &mut TestAppContext) {
        let state = cx.new(|_| AppState::new());
        let composer = cx.new(|cx| Composer::new(state, cx));
        composer.update(cx, |composer, cx| {
            let original = appshots::tests::shot();
            let mut fresh = original.clone();
            fresh.id = "fresh".into();
            composer.stage_appshot_for("minted".into(), original.clone(), cx);
            composer.stage_appshot(fresh, cx);
            composer.restore_failed_appshots(&[original.clone()], "minted", "");
            assert_eq!(composer.staged_appshots().len(), 2);
            assert_eq!(
                composer.staged_appshots()[0].accessibility,
                original.accessibility
            );
            assert_eq!(
                composer.staged_appshots()[0].screenshot.id,
                original.screenshot.id
            );
            assert_eq!(composer.staged_appshots()[1].id, "fresh");
            assert!(!composer.appshots.contains_key("minted"));
        });
    }

    #[gpui::test]
    fn remote_queue_removal_recovers_both_appshot_drafts(cx: &mut TestAppContext) {
        let state = cx.new(|_| AppState::new());
        let composer = cx.new(|cx| Composer::new(state, cx));
        composer.update(cx, |composer, cx| {
            let original = appshots::tests::shot();
            let mut edited = original.clone();
            edited.id = "edited".into();
            composer.stage_appshot(edited, cx);
            composer.queue_edit_draft = Some(("original".into(), vec![], vec![original]));
            composer.editing_queued = Some("removed-row".into());
            composer
                .input
                .update(cx, |input, cx| input.set_text("edited", cx));
            composer.on_state_changed(cx);
            assert!(composer.editing_queued.is_none());
            assert_eq!(composer.staged_appshots().len(), 2);
            assert_eq!(composer.input.read(cx).text(), "original\n\nedited");
        });
    }
}

#[cfg(feature = "appshots-fixture")]
impl Composer {
    pub fn fixture_clear_appshots(&mut self, cx: &mut Context<Self>) {
        self.appshots.clear();
        cx.notify();
    }

    pub fn fixture_draft(&mut self, text: &str, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.set_text(text, cx));
        cx.notify();
    }
}

#[cfg(test)]
#[path = "composer_dictation_tests.rs"]
mod dictation_tests;
