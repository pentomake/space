use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::rc::Rc;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, Bounds, ClipboardItem, ContentMask, Context, Entity, ListAlignment, ListOffset,
    ListScrollEvent, ListState, MouseButton, MouseMoveEvent, MouseUpEvent, ObjectFit, PathBuilder,
    Pixels, Point, ScrollDelta, ScrollWheelEvent, SharedString, StyledImage as _, StyledText,
    Subscription, Task, TextAlign, TextRun, Window, canvas, div, img, list, point, prelude::*, px,
    size,
};

use space_doc::{MessagePart, MessageRole, MessageStatus, SessionMessageEntry, SubagentStatus};
use space_proto::view::{AnswerLine, InputOutcome};
use space_proto::{HarnessId, ToolCall};

use crate::markdown::mermaid_cache::{self, MermaidCache};
use crate::markdown::parser::{
    Block, BlockTree, IncrementalParser, InlineRun, InlineStyle, parse_full,
};
use crate::markdown::render::{self, RenderCache, RenderOptions};
use crate::markdown::veil::RowVeil;
use crate::motion::{self, AnimationExt as _};
use crate::notice::{NoticeChipIcon::Tile, notice_chip_with_action};
use crate::state::AppState;
use crate::syntax_cache::{DocumentHighlightKey, SyntaxHighlightCache};
use crate::theme::Theme;
use space_syntax::LanguageId as Lang;

pub const STICK_THRESHOLD_PX: f32 = 70.0;

pub const OVERDRAW_PX: f32 = 320.0;

pub const SCROLL_BUTTON_THRESHOLD_PX: f32 = 320.0;

fn jump_visibility(was_shown: bool, distance: f32) -> bool {
    distance
        > if was_shown {
            AT_BOTTOM_PX
        } else {
            SCROLL_BUTTON_THRESHOLD_PX
        }
}

const MAX_SAVED_VIEWPORTS: usize = 256;

const MAX_PENDING_QUEUED_TURNS: usize = 256;

const LOADER_DELAY: Duration = Duration::from_millis(300);

const SELECTION_SCROLL_TICK_MS: u64 = 24;
const SELECTION_SCROLL_EDGE_PX: f32 = 36.0;
const SELECTION_SCROLL_MAX_STEP_PX: f32 = 24.0;

pub const CHIP_HEIGHT: f32 = 38.0;
pub const CHIP_GAP: f32 = 0.0;
pub const CHIP_CARD_HEIGHT: f32 = 30.0;

const CHIP_HEADER_HEIGHT: f32 = CHIP_CARD_HEIGHT - 2.0;

const ACTIVITY_GUTTER_WIDTH: f32 = 48.0;
const ACTIVITY_TEXT_GAP: f32 = 8.0;
const ACTIVITY_TRUNK_X: f32 = 12.5;
const ACTIVITY_BEND_RADIUS: f32 = 6.0;
const ACTIVITY_BRANCH_END_X: f32 = 28.0;
const ACTIVITY_ICON_LEFT: f32 = 32.0;
const ACTIVITY_ICON_SIZE: f32 = 16.0;
const TOOL_TEXT_SIZE: f32 = 12.0;
const TOOL_LABEL_SIZE: f32 = TOOL_TEXT_SIZE;
const TOOL_LABEL_LINE_HEIGHT: f32 = 18.0;
const TOOL_GROUP_HEADER_HEIGHT: f32 = 26.0;

const TOOL_TREE_ROW_HEIGHT: f32 = 32.0;
const TOOL_FOLD: motion::MotionSpec = motion::MotionSpec::new(140, motion::EASE_OUT);

const TOOL_GROUP_SHIMMER_DURATION: Duration = Duration::from_millis(3_400);
const TOOL_GROUP_SHIMMER_HALF_WIDTH: f32 = 0.36;
const TOOL_GROUP_SHIMMER_STRIP_WIDTH: f32 = 2.0;
const TOOL_ROW_REVEAL: motion::MotionSpec = motion::MotionSpec::new(360, motion::EASE_OUT_EXPO);

const TOOL_CONNECTOR_REVEAL: motion::MotionSpec =
    motion::MotionSpec::new(480, motion::EASE_OUT_QUINT);
const TOOL_FIRST_ROW_DELAY_MS: u64 = 90;
const TOOL_ROW_STAGGER_MS: u64 = 65;

pub(crate) fn selection_scroll_step(bounds: Bounds<Pixels>, position: Point<Pixels>) -> f32 {
    let height = f32::from(bounds.size.height);
    if height <= 0.0 {
        return 0.0;
    }
    let edge = SELECTION_SCROLL_EDGE_PX.min(height / 3.0);
    if edge <= 0.0 {
        return 0.0;
    }
    let y = f32::from(position.y);
    let top = f32::from(bounds.top());
    let bottom = f32::from(bounds.bottom());
    let scaled = |penetration: f32| {
        let t = (penetration / edge).clamp(0.0, 1.0);
        SELECTION_SCROLL_MAX_STEP_PX * t * t
    };
    if y < top + edge {
        -scaled(top + edge - y)
    } else if y > bottom - edge {
        scaled(y - (bottom - edge))
    } else {
        0.0
    }
}
const CHIPS_TOP_PAD: f32 = 2.0;

const FOLD_TWEEN_WINDOW: std::time::Duration = std::time::Duration::from_millis(400);

pub const USER_COLLAPSED_LINES: usize = 5;

pub const USER_LINE_HEIGHT: f32 = 22.0;

pub const USER_COLLAPSE_CHARS: usize = 400;

const USER_TOGGLE_GAP: f32 = 8.0;

const USER_FOLD_FADE_LINES: f32 = 1.5;

const USER_FOLD_OVERDRAW_LINES: usize = 2;

const USER_CAPTION_GAP: f32 = 6.0;

pub const ATT_THUMB_W: f32 = 112.0;
pub const ATT_THUMB_H: f32 = 80.0;

pub const SPRING_DAMPING: f32 = 0.7;

pub const SPRING_STIFFNESS: f32 = 0.05;

pub const SPRING_MASS: f32 = 1.25;

pub const SPRING_FRAME_MS: f32 = 1000.0 / 60.0;

pub const SPRING_MAX_CATCHUP_FRAMES: f32 = 8.0;

pub const SPRING_GROWTH_EMA: f32 = 0.12;

pub const SPRING_CHASE_MAX_LEAD: f32 = 32.0;

pub const AT_BOTTOM_PX: f32 = 2.0;

fn should_anchor_live_stream(pinned: bool, distance_from_bottom: f32, streaming: bool) -> bool {
    pinned && streaming && distance_from_bottom <= AT_BOTTOM_PX
}

pub const SPRING_SETTLE_GRACE_MS: u64 = 500;

pub const GLIDE_MAX_VIEWPORTS: f32 = 2.5;

pub(crate) const OWN_SEND_TOP_INSET_PX: f32 = Theme::TITLEBAR_HEIGHT + 10.0;

const OWN_SEND_SCROLL_SLACK_PX: f32 = 2.0;

const OWN_SEND_GLIDE_RETAIN: f32 = 0.85;

const OWN_SEND_GLIDE_SNAP_PX: f32 = 1.0;

fn own_turn_glide_crossed(offset: ListOffset, anchor_ix: usize, inset: f32) -> bool {
    offset.item_ix > anchor_ix
        || (offset.item_ix == anchor_ix && f32::from(offset.offset_in_item) > -inset)
}

#[derive(Debug, Clone, Copy)]
pub struct StickSpring {
    velocity: f32,

    target_vel: f32,

    last_target: Option<f32>,
}

impl Default for StickSpring {
    fn default() -> Self {
        Self::new()
    }
}

impl StickSpring {
    pub fn new() -> Self {
        Self {
            velocity: 0.0,
            target_vel: 0.0,
            last_target: None,
        }
    }

    pub fn reset(&mut self) {
        *self = Self::new();
    }

    pub fn is_idle(&self) -> bool {
        self.velocity < 0.05 && self.target_vel < 0.05
    }

    fn needs_frame(distance: f32) -> bool {
        distance > 0.5
    }

    #[cfg(test)]
    pub(crate) fn target_vel(&self) -> f32 {
        self.target_vel
    }

    pub fn step(&mut self, mut pos: f32, target: f32, mut frames: f32) -> f32 {
        let grew = self.last_target.map_or(0.0, |last| target - last);
        self.last_target = Some(target);
        if grew < -1.0 {
            self.target_vel = 0.0;
        } else {
            let observed = grew.max(0.0) / frames.max(0.25);
            self.target_vel += SPRING_GROWTH_EMA * (observed - self.target_vel);
        }
        let chase = target - (self.target_vel * 9.0).min(SPRING_CHASE_MAX_LEAD);
        let mut v = self.velocity;
        while frames > 0.0 {
            let h = frames.min(1.0);
            frames -= h;
            let diff = (chase - pos).max(0.0);
            v += h * ((SPRING_DAMPING * v + SPRING_STIFFNESS * diff) / SPRING_MASS - v);
            pos = (pos + (v + self.target_vel) * h).min(target);
        }
        self.velocity = v;
        if target - pos <= 0.5 { target } else { pos }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolItemKind {
    Call,
    Thought,
    Note,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolItem {
    pub part_id: String,
    pub call: ToolCall,
    pub is_error: bool,
    pub resolved: bool,

    pub detail: Option<Arc<ToolDetail>>,

    pub invocation: Option<Arc<ToolDetail>>,

    pub output_ref: Option<SharedString>,

    pub output_bytes: Option<u64>,

    pub diff_ref: Option<SharedString>,

    pub subagent_ref: Option<SharedString>,

    pub subagent_status: Option<SubagentStatus>,

    pub subagent_tail: Option<SharedString>,

    pub kind: ToolItemKind,

    pub images: Arc<[SharedString]>,
}

fn is_agent_call(call: &ToolCall) -> bool {
    call.is_subagent_spawn()
}

fn is_agent_tool(item: &ToolItem) -> bool {
    is_agent_call(&item.call)
}

fn is_spawn_link(item: &ToolItem) -> bool {
    is_agent_call(&item.call) && item.subagent_ref.is_some()
}

fn tool_group_collapses(tools: &[ToolItem]) -> bool {
    tools.iter().any(|t| !is_agent_tool(t))
}

const THOUGHT_WRAP_COLS: usize = 96;

fn thought_lines(tree: &BlockTree) -> Vec<Vec<InlineRun>> {
    let mut out: Vec<Vec<InlineRun>> = Vec::new();
    for top in &tree.blocks {
        if !out.is_empty() {
            out.push(Vec::new());
        }
        thought_block_lines(&top.block, 0, &mut out);
    }
    while out
        .last()
        .is_some_and(|l| l.iter().all(|r| r.text.trim().is_empty()))
    {
        out.pop();
    }
    out
}

fn indent_run(indent: usize) -> Vec<InlineRun> {
    vec![InlineRun {
        text: " ".repeat(indent),
        style: InlineStyle::default(),
    }]
}

fn push_styled(line: &mut Vec<InlineRun>, text: &str, style: &InlineStyle) {
    if text.is_empty() {
        return;
    }
    match line.last_mut() {
        Some(last) if last.style == *style => last.text.push_str(text),
        _ => line.push(InlineRun {
            text: text.to_owned(),
            style: style.clone(),
        }),
    }
}

fn finish_line(indent: usize, mut line: Vec<InlineRun>) -> Vec<InlineRun> {
    let mut full = indent_run(indent);
    full.append(&mut line);
    full
}

fn wrap_styled_runs(runs: &[InlineRun], indent: usize, out: &mut Vec<Vec<InlineRun>>) {
    let budget = THOUGHT_WRAP_COLS.saturating_sub(indent).max(16);
    let mut segments: Vec<Vec<InlineRun>> = vec![Vec::new()];
    for run in runs {
        let math;
        let run = if run.style.math {
            math = InlineRun {
                text: format!("${}$", run.text),
                style: InlineStyle {
                    code: true,
                    math: false,
                    ..run.style.clone()
                },
            };
            &math
        } else {
            run
        };
        for (ix, piece) in run.text.split('\n').enumerate() {
            if ix > 0 {
                segments.push(Vec::new());
            }
            if !piece.is_empty() {
                segments.last_mut().unwrap().push(InlineRun {
                    text: piece.to_owned(),
                    style: run.style.clone(),
                });
            }
        }
    }
    for segment in segments {
        let mut tokens: Vec<Vec<InlineRun>> = Vec::new();
        let mut in_token = false;
        for run in &segment {
            let text = run.text.as_str();
            let mut pos = 0;
            while pos < text.len() {
                let rest = &text[pos..];
                let ws = rest.chars().next().is_some_and(char::is_whitespace);
                let end = rest
                    .char_indices()
                    .find(|(_, c)| c.is_whitespace() != ws)
                    .map_or(text.len(), |(i, _)| pos + i);
                if ws {
                    in_token = false;
                } else {
                    if !in_token {
                        tokens.push(Vec::new());
                        in_token = true;
                    }
                    push_styled(tokens.last_mut().unwrap(), &text[pos..end], &run.style);
                }
                pos = end;
            }
        }
        let mut line: Vec<InlineRun> = Vec::new();
        let mut len = 0usize;
        for token in tokens {
            let tok_len: usize = token.iter().map(|r| r.text.chars().count()).sum();
            if tok_len > budget {
                if len > 0 {
                    out.push(finish_line(indent, std::mem::take(&mut line)));
                    len = 0;
                }
                for piece in token {
                    let mut chars = piece.text.chars();
                    loop {
                        let chunk: String = chars.by_ref().take(budget - len).collect();
                        if chunk.is_empty() {
                            break;
                        }
                        len += chunk.chars().count();
                        push_styled(&mut line, &chunk, &piece.style);
                        if len == budget {
                            out.push(finish_line(indent, std::mem::take(&mut line)));
                            len = 0;
                        }
                    }
                }
                continue;
            }
            if len > 0 && len + 1 + tok_len > budget {
                out.push(finish_line(indent, std::mem::take(&mut line)));
                len = 0;
            }
            if len > 0 {
                if let Some(last) = line.last_mut() {
                    last.text.push(' ');
                }
                len += 1;
            }
            for piece in token {
                push_styled(&mut line, &piece.text, &piece.style);
            }
            len += tok_len;
        }
        if len > 0 {
            out.push(finish_line(indent, line));
        }
    }
}

fn thought_block_lines(block: &Block, indent: usize, out: &mut Vec<Vec<InlineRun>>) {
    match block {
        Block::Paragraph { runs } => wrap_styled_runs(runs, indent, out),
        Block::Heading { runs, .. } => {
            let bold: Vec<InlineRun> = runs
                .iter()
                .map(|r| {
                    let mut r = r.clone();
                    r.style.bold = true;
                    r
                })
                .collect();
            wrap_styled_runs(&bold, indent, out);
        }

        Block::CodeBlock { code, .. } | Block::Math { tex: code } => {
            let style = InlineStyle {
                code: true,
                ..InlineStyle::default()
            };
            for line in code.lines() {
                for chunk in wrap_cols(line, THOUGHT_WRAP_COLS.saturating_sub(indent).max(16)) {
                    let mut row = indent_run(indent);
                    if !chunk.is_empty() {
                        row.push(InlineRun {
                            text: chunk.to_string(),
                            style: style.clone(),
                        });
                    }
                    out.push(row);
                }
            }
        }
        Block::List {
            ordered_start,
            items,
        } => {
            for (ix, item) in items.iter().enumerate() {
                let marker = match ordered_start {
                    Some(start) => format!("{}. ", start + ix as u64),
                    None => "• ".to_string(),
                };
                let inner = indent + marker.chars().count();
                let mark = out.len();
                for child in item {
                    thought_block_lines(child, inner, out);
                }
                if out.len() == mark {
                    out.push(indent_run(inner));
                }

                if let Some(first) = out[mark].first_mut() {
                    first.text = format!("{}{marker}", " ".repeat(indent));
                }
            }
        }
        Block::BlockQuote { children } => {
            let mark = out.len();
            for (ix, child) in children.iter().enumerate() {
                if ix > 0 {
                    out.push(Vec::new());
                }
                thought_block_lines(child, indent + 2, out);
            }

            for line in &mut out[mark..] {
                if let Some(first) = line.first_mut()
                    && first.text.len() >= indent + 2
                {
                    first.text.replace_range(indent..indent + 2, "│ ");
                }
            }
        }
        Block::Table { header, rows, .. } => {
            let join = |cells: &[Vec<InlineRun>], bold: bool| -> Vec<InlineRun> {
                let mut line: Vec<InlineRun> = Vec::new();
                for (ix, cell) in cells.iter().enumerate() {
                    if ix > 0 {
                        push_styled(&mut line, " · ", &InlineStyle::default());
                    }
                    for r in cell {
                        let mut r = r.clone();
                        r.style.bold |= bold;
                        line.push(r);
                    }
                }
                line
            };
            wrap_styled_runs(&join(header, true), indent, out);
            for row in rows {
                wrap_styled_runs(&join(row, false), indent, out);
            }
        }
        Block::Rule => {
            let mut row = indent_run(indent);
            row.push(InlineRun {
                text: "———".into(),
                style: InlineStyle::default(),
            });
            out.push(row);
        }
    }
}

fn thought_item(part_id: &str, tree: &BlockTree, live: bool) -> ToolItem {
    let mut lines = thought_lines(tree);
    let truncated_by = lines.len().saturating_sub(OUTPUT_DETAIL_MAX_LINES);
    if truncated_by > 0 {
        if live {
            lines.drain(..truncated_by);

            while lines
                .first()
                .is_some_and(|l| l.iter().all(|r| r.text.trim().is_empty()))
            {
                lines.remove(0);
            }
        } else {
            lines.truncate(OUTPUT_DETAIL_MAX_LINES);
        }
    }
    ToolItem {
        part_id: part_id.into(),
        call: ToolCall::Unknown {
            name: "Thought process".into(),
            input: None,
        },
        is_error: false,
        resolved: !live,
        detail: (!lines.is_empty()).then(|| {
            Arc::new(ToolDetail::Thought {
                lines,
                truncated_by,
            })
        }),
        invocation: None,
        output_ref: None,
        output_bytes: None,
        diff_ref: None,
        subagent_ref: None,
        subagent_status: None,
        subagent_tail: None,
        kind: ToolItemKind::Thought,
        images: Arc::new([]),
    }
}

fn note_item(part_id: &str, tree: &BlockTree, live: bool) -> ToolItem {
    let mut item = thought_item(part_id, tree, live);
    item.call = ToolCall::Unknown {
        name: "Note".into(),
        input: None,
    };
    item.kind = ToolItemKind::Note;
    item
}

#[derive(Debug, Clone, PartialEq)]
pub enum ToolDetail {
    Output {
        lines: Vec<SharedString>,
        truncated_by: usize,
    },

    Thought {
        lines: Vec<Vec<InlineRun>>,
        truncated_by: usize,
    },

    Diff {
        file: Arc<crate::changes::FileDiff>,
        old_text: Option<Arc<str>>,
        new_text: Option<Arc<str>>,
    },

    Stats {
        stats: Arc<Vec<space_doc::ToolDiffStat>>,
    },
}

pub const OUTPUT_DETAIL_MAX_LINES: usize = 24;

pub const DIFF_DETAIL_MAX_LINES: usize = 600;

pub const OUTPUT_LINE_HEIGHT: f32 = 18.0;

const OUTPUT_BODY_PAD: f32 = 12.0;

const DETAIL_SEPARATOR: f32 = 1.0;

pub fn tool_detail(
    output: Option<&str>,
    diff: Option<&space_proto::ToolDiff>,
    diff_stats: Option<&[space_doc::ToolDiffStat]>,
) -> Option<ToolDetail> {
    if let Some(diff) = diff {
        let mut file = diff_to_file(diff);
        if file.hunks.is_empty() {
            return None;
        }

        crate::changes::truncate_file_lines(&mut file, DIFF_DETAIL_MAX_LINES);
        return Some(ToolDetail::Diff {
            file: Arc::new(file),
            old_text: diff.old_text.as_deref().map(Arc::from),
            new_text: Some(Arc::from(diff.new_text.as_str())),
        });
    }
    if let Some(stats) = diff_stats.filter(|s| !s.is_empty()) {
        return Some(ToolDetail::Stats {
            stats: Arc::new(stats.to_vec()),
        });
    }
    let output = output?;
    let mut lines: Vec<SharedString> = output.lines().map(output_line).collect();

    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    if lines.is_empty() {
        return None;
    }
    let truncated_by = lines.len().saturating_sub(OUTPUT_DETAIL_MAX_LINES);
    lines.truncate(OUTPUT_DETAIL_MAX_LINES);
    Some(ToolDetail::Output {
        lines,
        truncated_by,
    })
}

const OUTPUT_LINE_MAX_CHARS: usize = 8 * 1024;

fn output_line(line: &str) -> SharedString {
    match line.char_indices().nth(OUTPUT_LINE_MAX_CHARS) {
        Some((cut, _)) => SharedString::from(format!("{}…", &line[..cut])),
        None => SharedString::from(line.to_owned()),
    }
}

pub const CALL_WRAP_COLS: usize = 80;

fn wrap_cols(line: &str, cols: usize) -> Vec<SharedString> {
    if line.chars().count() <= cols {
        return vec![SharedString::from(line.to_owned())];
    }
    line.chars()
        .collect::<Vec<_>>()
        .chunks(cols)
        .map(|chunk| SharedString::from(chunk.iter().collect::<String>()))
        .collect()
}

pub fn call_block(call: &ToolCall) -> Option<ToolDetail> {
    let text: String = match call {
        ToolCall::Exec { command } => command.clone(),
        ToolCall::ReadFile { path } => path.clone(),
        ToolCall::WriteFile { path, content } => match content {
            Some(content) => format!("{path}\n{content}"),
            None => path.clone(),
        },
        ToolCall::EditFile { path, .. } => path.clone(),
        ToolCall::ApplyPatch { path } => path.clone().unwrap_or_else(|| "workspace".into()),
        ToolCall::Search { pattern, path } => match path {
            Some(path) => format!("{pattern} in {path}"),
            None => pattern.clone(),
        },
        ToolCall::Glob { pattern } => pattern.clone(),
        ToolCall::WebFetch { url, prompt } => match prompt {
            Some(prompt) => format!("{url}\n{prompt}"),
            None => url.clone(),
        },
        ToolCall::WebSearch { query } => query.clone(),
        ToolCall::Todo { items } => items
            .iter()
            .map(|i| {
                let mark = match i.status() {
                    space_proto::TodoStatus::Completed => "[x]",
                    space_proto::TodoStatus::InProgress => "[~]",
                    space_proto::TodoStatus::Pending => "[ ]",
                };
                format!("{mark} {}", i.text)
            })
            .collect::<Vec<_>>()
            .join("\n"),
        ToolCall::Mcp {
            server,
            tool,
            input,
        } => match input {
            Some(input) => format!(
                "{server} · {tool}\n{}",
                serde_json::to_string_pretty(input).unwrap_or_default()
            ),
            None => format!("{server} · {tool}"),
        },
        ToolCall::Unknown { name, input } => match input {
            Some(input) => format!(
                "{name}\n{}",
                serde_json::to_string_pretty(input).unwrap_or_default()
            ),
            None => name.clone(),
        },
    };
    let mut lines: Vec<SharedString> = text
        .lines()
        .flat_map(|l| wrap_cols(l, CALL_WRAP_COLS))
        .collect();
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    if lines.is_empty() {
        return None;
    }
    let truncated_by = lines.len().saturating_sub(OUTPUT_DETAIL_MAX_LINES);
    lines.truncate(OUTPUT_DETAIL_MAX_LINES);
    Some(ToolDetail::Output {
        lines,
        truncated_by,
    })
}

pub fn diff_to_file(diff: &space_proto::ToolDiff) -> crate::changes::FileDiff {
    use crate::changes::{DiffLine, FileDiff, FileStatus, Hunk, LineKind};
    let old = diff.old_text.as_deref().unwrap_or("");
    let text_diff = similar::TextDiff::from_lines(old, &diff.new_text);
    let mut hunks = Vec::new();
    let (mut additions, mut deletions) = (0u32, 0u32);
    let mut max_line = 0u32;
    for group in text_diff.grouped_ops(3) {
        let (Some(first), Some(last)) = (group.first(), group.last()) else {
            continue;
        };
        let old_range = first.old_range().start..last.old_range().end;
        let new_range = first.new_range().start..last.new_range().end;
        let header = format!(
            "@@ -{},{} +{},{} @@",
            old_range.start + 1,
            old_range.len(),
            new_range.start + 1,
            new_range.len(),
        );
        let mut lines = Vec::new();
        for op in &group {
            for change in text_diff.iter_changes(op) {
                let kind = match change.tag() {
                    similar::ChangeTag::Delete => {
                        deletions += 1;
                        LineKind::Del
                    }
                    similar::ChangeTag::Insert => {
                        additions += 1;
                        LineKind::Add
                    }
                    similar::ChangeTag::Equal => LineKind::Context,
                };
                let old_no = change.old_index().map(|n| n as u32 + 1);
                let new_no = change.new_index().map(|n| n as u32 + 1);
                max_line = max_line.max(old_no.unwrap_or(0)).max(new_no.unwrap_or(0));
                lines.push(DiffLine {
                    kind,
                    old_no,
                    new_no,
                    text: change.value().trim_end_matches('\n').to_owned(),
                });
            }
        }
        hunks.push(Hunk { header, lines });
    }
    FileDiff {
        path: diff.path.clone(),
        old_path: None,
        status: if diff.old_text.is_none() {
            FileStatus::Added
        } else {
            FileStatus::Modified
        },
        binary: false,
        notices: Vec::new(),
        hunks,
        additions,
        deletions,
        max_line,
    }
}

#[derive(Clone)]
pub enum RowKind {
    GeneratedImage {
        owner: String,
        path: String,
        name: String,
        mime_type: String,
    },

    Visual {
        owner: String,
        path: String,
        title: String,
    },
    User {
        text: SharedString,

        mentions: Arc<Vec<crate::composer::SentMentionSpan>>,

        markdown: Option<UserMarkdown>,

        attachments: Arc<Vec<crate::attachments::UserImageAttachment>>,

        badges: Arc<Vec<crate::badges::MessageBadge>>,

        sender: Option<AgentSender>,

        pending: bool,
    },

    SentMessage {
        to: SharedString,

        pending: bool,
        failed: bool,
    },

    Markdown {
        tree: Arc<BlockTree>,
        block_ix: usize,
    },

    LiveMarkdown {
        tree: Arc<BlockTree>,
        block_ix: usize,
    },
    ToolGroup {
        summary: SharedString,
        tools: Arc<Vec<ToolItem>>,
        auto_open: bool,

        worked_secs: Option<i64>,

        compact_shell: bool,
    },
    InputChip {
        header: SharedString,

        outcome: InputOutcome,
    },
    ErrorChip {
        message: SharedString,
    },

    ForkMarker {
        source_chat_id: SharedString,
        source_title: SharedString,
    },

    SwitchMarker {
        from: SharedString,
        to: SharedString,
        from_harness: Option<HarnessId>,
        to_harness: Option<HarnessId>,
    },
}

fn generated_image_devices(owner: &str, fallback: &[String]) -> Vec<String> {
    let mut devices = Vec::new();
    for device in std::iter::once(owner).chain(fallback.iter().map(String::as_str)) {
        if !device.is_empty() && !devices.iter().any(|id| id == device) {
            devices.push(device.to_owned());
        }
    }
    devices
}

#[derive(Clone)]
pub struct Row {
    pub id: SharedString,
    pub version: u64,

    pub turn_start: bool,
    pub kind: RowKind,

    pub entry_id: SharedString,

    pub timestamp: Option<i64>,

    pub copy_text: Option<SharedString>,

    pub compact_fold: Option<SharedString>,
}

pub fn format_timestamp<Tz: chrono::TimeZone>(ms: i64, tz: &Tz) -> String
where
    Tz::Offset: std::fmt::Display,
{
    match chrono::DateTime::from_timestamp_millis(ms) {
        Some(utc) => utc
            .with_timezone(tz)
            .format("%b %-d, %-I:%M %p")
            .to_string(),
        None => String::new(),
    }
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x1_0000_01b3);
    }
    hash
}

fn tool_fingerprint(tools: &[ToolItem], auto_open: bool) -> u64 {
    let mut acc = Vec::with_capacity(tools.len() * 8 + 1);
    for t in tools {
        acc.extend_from_slice(t.part_id.as_bytes());
        acc.push(0);
        let (label, detail) = tool_chip_content(&t.call);
        acc.extend_from_slice(label.as_bytes());
        acc.extend_from_slice(&(detail.len() as u32).to_le_bytes());
        acc.push(t.is_error as u8 | (t.resolved as u8) << 1);

        acc.push(t.kind as u8);
        acc.push(t.images.len() as u8);

        match t.detail.as_deref() {
            None => acc.push(0),
            Some(ToolDetail::Output {
                lines,
                truncated_by,
            }) => {
                acc.push(1);
                acc.extend_from_slice(&(lines.len() as u32).to_le_bytes());
                acc.extend_from_slice(&(*truncated_by as u32).to_le_bytes());
                let bytes: usize = lines.iter().map(|l| l.len()).sum();
                acc.extend_from_slice(&(bytes as u32).to_le_bytes());
            }
            Some(ToolDetail::Thought {
                lines,
                truncated_by,
            }) => {
                acc.push(4);
                acc.extend_from_slice(&(lines.len() as u32).to_le_bytes());
                acc.extend_from_slice(&(*truncated_by as u32).to_le_bytes());
                for line in lines {
                    for run in line {
                        acc.extend_from_slice(run.text.as_bytes());
                        acc.push(
                            run.style.bold as u8
                                | (run.style.italic as u8) << 1
                                | (run.style.code as u8) << 2
                                | (run.style.strikethrough as u8) << 3
                                | (run.style.link.is_some() as u8) << 4
                                | (run.style.math as u8) << 5,
                        );
                    }
                    acc.push(b'\n');
                }
            }
            Some(ToolDetail::Diff { file, .. }) => {
                acc.push(2);
                acc.extend_from_slice(file.path.as_bytes());
                acc.extend_from_slice(&file.additions.to_le_bytes());
                acc.extend_from_slice(&file.deletions.to_le_bytes());
                acc.extend_from_slice(&(file.hunks.len() as u32).to_le_bytes());
            }
            Some(ToolDetail::Stats { stats }) => {
                acc.push(3);
                for stat in stats.iter() {
                    acc.extend_from_slice(stat.path.as_bytes());
                    acc.extend_from_slice(&stat.additions.to_le_bytes());
                    acc.extend_from_slice(&stat.deletions.to_le_bytes());
                }
            }
        }

        if let Some(ToolDetail::Output {
            lines,
            truncated_by,
        }) = t.invocation.as_deref()
        {
            for line in lines {
                acc.extend_from_slice(line.as_bytes());
            }
            acc.extend_from_slice(&(*truncated_by as u32).to_le_bytes());
        }

        acc.push(t.output_ref.is_some() as u8 | (t.diff_ref.is_some() as u8) << 1);

        acc.push(
            t.subagent_ref.is_some() as u8
                | match t.subagent_status {
                    None => 0,
                    Some(SubagentStatus::Running) => 1 << 1,
                    Some(SubagentStatus::Done) => 2 << 1,
                    Some(SubagentStatus::Failed) => 3 << 1,
                },
        );
        if let Some(tail) = &t.subagent_tail {
            acc.extend_from_slice(tail.as_bytes());
        }
    }
    acc.push(auto_open as u8);
    fnv1a(&acc)
}

fn assistant_copy_text(entry: &SessionMessageEntry) -> Option<SharedString> {
    let text = entry
        .parts
        .iter()
        .filter_map(|part| match part {
            MessagePart::Text { text, .. } if !text.trim().is_empty() => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    (!text.is_empty()).then(|| text.into())
}

pub fn user_message_needs_collapse(text: &str) -> bool {
    text.lines().count() > USER_COLLAPSED_LINES || text.chars().count() > USER_COLLAPSE_CHARS
}

pub fn user_resize_duration_ms(height_delta: f32) -> u64 {
    (220.0 + height_delta.max(0.0) * 0.32).min(850.0).round() as u64
}

pub fn user_resize_spec(height_delta: f32) -> motion::MotionSpec {
    let curve = if height_delta > 500.0 {
        motion::EASE_IN_OUT
    } else {
        motion::EASE_OUT
    };
    motion::MotionSpec::new(user_resize_duration_ms(height_delta), curve)
}

#[cfg(test)]
thread_local! { static FORBID_ROW_PREPARATION: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }

pub fn rows_for_entry(
    entry: &SessionMessageEntry,
    pending: bool,
    compact: bool,
    parse: &mut dyn FnMut(&str, &str) -> Arc<BlockTree>,
) -> Vec<Row> {
    #[cfg(test)]
    FORBID_ROW_PREPARATION
        .with(|forbidden| assert!(!forbidden.get(), "row preparation ran on the UI thread"));
    let mut rows: Vec<Row> = Vec::new();
    let streaming = entry.status == Some(MessageStatus::Streaming);
    let entry_id: SharedString = entry.id.clone().into();

    if entry.role == MessageRole::User {
        let raw: String = entry
            .parts
            .iter()
            .filter_map(|p| match p {
                MessagePart::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n\n");

        let parsed = crate::attachments::parse_user_message_images(&raw);

        let (body, badges) = crate::badges::split(&parsed.text);
        let (sender, body) = match agent_message_sender(&body) {
            Some((sender, body)) => (Some(sender), body.to_owned()),
            None => (None, body),
        };

        let chips = space_proto::attachment_mentions::attachment_mentions(&body);
        let mut attachments = parsed.attachments;
        let (text, mut mentions) = match crate::composer::sent_mention_display(&body) {
            Some((display, spans)) => (display, spans),
            None => (body, Vec::new()),
        };
        for span in &mut mentions {
            let Some(chip) = chips
                .iter()
                .find(|chip| Some(chip.index) == span.attachment)
            else {
                continue;
            };
            span.upload = attachments
                .iter()
                .find(|att| crate::attachments::chip_names_attachment(chip, &att.path))
                .map(|att| att.path.clone().into());
        }
        attachments.retain(|att| {
            att.appshot.is_some()
                || !chips
                    .iter()
                    .any(|chip| crate::attachments::chip_names_attachment(chip, &att.path))
        });
        let markdown = mentions
            .is_empty()
            .then(|| crate::markdown::parse_message(&text))
            .filter(|tree| !plain_markdown(tree))
            .map(|tree| UserMarkdown {
                folded: folded_markdown(&tree, USER_COLLAPSED_LINES + USER_FOLD_OVERDRAW_LINES)
                    .map(Arc::new),
                full: Arc::new(tree),
            });
        let copy_text = (!text.trim().is_empty()).then(|| SharedString::from(text.clone()));
        return vec![Row {
            id: entry.id.clone().into(),
            version: (raw.len() as u64) << 1 | pending as u64,
            turn_start: true,
            kind: RowKind::User {
                text: text.into(),
                mentions: Arc::new(mentions),
                markdown,
                attachments: Arc::new(attachments),
                badges: Arc::new(badges),
                sender,
                pending,
            },
            entry_id,

            timestamp: Some(entry.created_at),
            copy_text,
            compact_fold: None,
        }];
    }

    let last_part_ix = entry.parts.len().saturating_sub(1);

    let reply_start = (compact && !streaming)
        .then(|| {
            let mut start = entry.parts.iter().rposition(
                |part| matches!(part, MessagePart::Text { text, .. } if !text.trim().is_empty()),
            )?;
            while start > 0
                && matches!(
                    &entry.parts[start - 1],
                    MessagePart::Text { text, .. } if !text.trim().is_empty()
                )
            {
                start -= 1;
            }
            Some(start)
        })
        .flatten();
    let mut group_ix = 0usize;
    let mut pending_group: Vec<ToolItem> = Vec::new();
    let mut group_last_part_ix = 0usize;

    let mut compact_group_pos: Option<usize> = None;

    let flush_group =
        |rows: &mut Vec<Row>, group: &mut Vec<ToolItem>, group_ix: &mut usize, last_ix: usize| {
            if group.is_empty() {
                return;
            }
            let tools = std::mem::take(group);
            let auto_open = streaming && last_ix == last_part_ix;
            rows.push(Row {
                id: format!("{}#g{}", entry.id, group_ix).into(),
                version: tool_fingerprint(&tools, auto_open),
                turn_start: false,
                kind: RowKind::ToolGroup {
                    summary: tool_group_summary(&tools).into(),
                    tools: Arc::new(tools),
                    auto_open,
                    worked_secs: None,
                    compact_shell: false,
                },
                entry_id: entry.id.clone().into(),
                timestamp: None,
                copy_text: None,
                compact_fold: None,
            });
            *group_ix += 1;
        };

    for (part_ix, part) in entry.parts.iter().enumerate() {
        match part {
            MessagePart::Tool {
                call,
                is_error,
                resolved,
                output,
                diff,
                output_ref,
                output_bytes,
                diff_ref,
                diff_stats,
                subagent_ref,
                subagent_status,
                subagent_tail,
                ..
            } => {
                if !compact && let Some(sent) = space_proto::agent_messages::outgoing_messages(call)
                {
                    flush_group(
                        &mut rows,
                        &mut pending_group,
                        &mut group_ix,
                        group_last_part_ix,
                    );
                    for (message_ix, message) in sent.into_iter().enumerate() {
                        let version = {
                            use std::hash::{Hash, Hasher};
                            let mut h = std::collections::hash_map::DefaultHasher::new();
                            (&message.chat, *resolved, *is_error).hash(&mut h);
                            h.finish()
                        };
                        rows.push(Row {
                            id: format!("{}#{}.m{message_ix}", entry.id, part.id()).into(),
                            version,
                            turn_start: false,
                            copy_text: None,
                            kind: RowKind::SentMessage {
                                to: message.chat.into(),
                                pending: !*resolved,
                                failed: *is_error,
                            },
                            entry_id: entry.id.clone().into(),
                            timestamp: None,
                            compact_fold: None,
                        });
                    }
                    continue;
                }
                let item = ToolItem {
                    part_id: part.id().to_owned(),
                    call: call.clone(),
                    is_error: *is_error,
                    resolved: *resolved,
                    detail: tool_detail(output.as_deref(), diff.as_ref(), diff_stats.as_deref())
                        .map(Arc::new),
                    invocation: call_block(call).map(Arc::new),
                    output_ref: output_ref.clone().map(SharedString::from),
                    output_bytes: *output_bytes,
                    diff_ref: diff_ref.clone().map(SharedString::from),
                    subagent_ref: subagent_ref.clone().map(SharedString::from),
                    subagent_status: *subagent_status,
                    subagent_tail: subagent_tail.clone().map(SharedString::from),
                    kind: ToolItemKind::Call,
                    images: crate::tool_images::image_paths(call, output.as_deref()),
                };
                if compact {
                    compact_group_pos.get_or_insert(rows.len());
                } else if pending_group
                    .first()
                    .is_some_and(|head| is_agent_tool(head) != is_agent_tool(&item))
                {
                    flush_group(
                        &mut rows,
                        &mut pending_group,
                        &mut group_ix,
                        group_last_part_ix,
                    );
                }
                pending_group.push(item);
                group_last_part_ix = part_ix;
            }

            MessagePart::Reasoning { id: part_id, text } => {
                if text.trim().is_empty() {
                    continue;
                }

                let live = streaming && part_ix == last_part_ix;

                let tree = parse(&format!("{}#{}", entry.id, part_id), text);
                let item = thought_item(part_id, &tree, live);
                if compact {
                    compact_group_pos.get_or_insert(rows.len());
                } else if pending_group.first().is_some_and(is_agent_tool) {
                    flush_group(
                        &mut rows,
                        &mut pending_group,
                        &mut group_ix,
                        group_last_part_ix,
                    );
                }
                pending_group.push(item);
                group_last_part_ix = part_ix;
            }
            other => {
                if compact
                    && let MessagePart::Text { id: part_id, text } = other
                    && !text.trim().is_empty()
                    && reply_start.is_none_or(|start| part_ix < start)
                {
                    compact_group_pos.get_or_insert(rows.len());
                    let tree = parse(&format!("{}#{}", entry.id, part_id), text);
                    let live = streaming && part_ix == last_part_ix;
                    pending_group.push(note_item(part_id, &tree, live));
                    group_last_part_ix = part_ix;
                    continue;
                }
                if !compact {
                    flush_group(
                        &mut rows,
                        &mut pending_group,
                        &mut group_ix,
                        group_last_part_ix,
                    );
                }
                match other {
                    MessagePart::Text { id: part_id, text } => {
                        if text.trim().is_empty() {
                            continue;
                        }
                        let key = format!("{}#{}", entry.id, part_id);
                        let tree = parse(&key, text);

                        for block_ix in 0..tree.blocks.len() {
                            let range = &tree.blocks[block_ix].range;
                            let end = range.end.min(text.len());
                            let bytes = text
                                .as_bytes()
                                .get(range.start.min(end)..end)
                                .unwrap_or_default();
                            let version = (fnv1a(bytes) << 1) | streaming as u64;
                            rows.push(Row {
                                id: format!("{key}.{block_ix}").into(),
                                version,
                                turn_start: false,
                                entry_id: entry_id.clone(),
                                timestamp: None,
                                copy_text: None,
                                compact_fold: None,
                                kind: if streaming {
                                    RowKind::LiveMarkdown {
                                        tree: tree.clone(),
                                        block_ix,
                                    }
                                } else {
                                    RowKind::Markdown {
                                        tree: tree.clone(),
                                        block_ix,
                                    }
                                },
                            });
                        }
                    }
                    MessagePart::Image {
                        id: part_id,
                        path,
                        name,
                        mime_type,
                    } => {
                        rows.push(Row {
                            id: format!("{}#{}", entry.id, part_id).into(),
                            version: fnv1a(
                                format!("{}\0{path}\0{name}\0{mime_type}", entry.device_id)
                                    .as_bytes(),
                            ),
                            turn_start: false,
                            entry_id: entry_id.clone(),
                            timestamp: None,
                            copy_text: None,
                            compact_fold: None,
                            kind: RowKind::GeneratedImage {
                                owner: entry.device_id.clone(),
                                path: path.clone(),
                                name: name.clone(),
                                mime_type: mime_type.clone(),
                            },
                        });
                    }
                    MessagePart::Visual {
                        id: part_id,
                        path,
                        title,
                    } => {
                        rows.push(Row {
                            id: format!("{}#{}", entry.id, part_id).into(),
                            version: fnv1a(
                                format!("{}\0{path}\0{title}", entry.device_id).as_bytes(),
                            ),
                            turn_start: false,
                            entry_id: entry_id.clone(),
                            timestamp: None,
                            copy_text: None,
                            compact_fold: None,
                            kind: RowKind::Visual {
                                owner: entry.device_id.clone(),
                                path: path.clone(),
                                title: title.clone(),
                            },
                        });
                    }
                    MessagePart::Input {
                        id: part_id,
                        questions,
                        resolved,
                        answers,
                        ..
                    } => {
                        let header: SharedString =
                            space_proto::view::input_header(questions).into();
                        let outcome = space_proto::view::input_outcome(
                            questions,
                            *resolved,
                            answers.as_deref(),
                        );
                        rows.push(Row {
                            id: format!("{}#{}", entry.id, part_id).into(),
                            version: fnv1a(format!("{header}\0{outcome:?}").as_bytes()),
                            turn_start: false,
                            kind: RowKind::InputChip { header, outcome },
                            entry_id: entry_id.clone(),
                            timestamp: None,
                            copy_text: None,
                            compact_fold: None,
                        });
                    }
                    MessagePart::Error {
                        id: part_id,
                        message,
                    } => {
                        rows.push(Row {
                            id: format!("{}#{}", entry.id, part_id).into(),
                            version: message.len() as u64,
                            turn_start: false,
                            kind: RowKind::ErrorChip {
                                message: single_line(message).into(),
                            },
                            entry_id: entry_id.clone(),
                            timestamp: None,
                            copy_text: None,
                            compact_fold: None,
                        });
                    }
                    MessagePart::Fork {
                        id: part_id,
                        source_chat_id,
                        source_title,
                    } => {
                        rows.push(Row {
                            id: format!("{}#{}", entry.id, part_id).into(),
                            version: fnv1a(source_title.as_bytes()),
                            turn_start: false,
                            kind: RowKind::ForkMarker {
                                source_chat_id: source_chat_id.clone().into(),
                                source_title: single_line(source_title).into(),
                            },
                            entry_id: entry_id.clone(),
                            timestamp: None,
                            copy_text: None,
                            compact_fold: None,
                        });
                    }
                    MessagePart::Switch {
                        id: part_id,
                        from,
                        to,
                        from_harness,
                        to_harness,
                    } => {
                        let from_harness = from_harness.as_deref().and_then(HarnessId::from_slug);
                        let to_harness = to_harness.as_deref().and_then(HarnessId::from_slug);
                        rows.push(Row {
                            id: format!("{}#{}", entry.id, part_id).into(),
                            version: fnv1a(
                                format!("{from}\u{1}{to}\u{1}{from_harness:?}\u{1}{to_harness:?}")
                                    .as_bytes(),
                            ),
                            turn_start: false,
                            kind: RowKind::SwitchMarker {
                                from: single_line(from).into(),
                                to: single_line(to).into(),
                                from_harness,
                                to_harness,
                            },
                            entry_id: entry_id.clone(),
                            timestamp: None,
                            copy_text: None,
                            compact_fold: None,
                        });
                    }

                    MessagePart::Tool { .. } | MessagePart::Reasoning { .. } => {}
                }
            }
        }
    }
    if compact {
        if !pending_group.is_empty() {
            let tools = std::mem::take(&mut pending_group);
            let work_id: SharedString = format!("{}#work", entry.id).into();
            let work_parts: Vec<MessagePart> = entry
                .parts
                .iter()
                .enumerate()
                .filter(|(ix, part)| is_compact_work_part(*ix, part, reply_start))
                .map(|(_, part)| part.clone())
                .collect();
            let mut inner = if work_parts.is_empty() {
                Vec::new()
            } else {
                let work_entry = SessionMessageEntry {
                    parts: work_parts,
                    duration_ms: None,
                    continuation_of: None,
                    ..entry.clone()
                };
                rows_for_entry(&work_entry, pending, false, parse)
            };
            for row in &mut inner {
                row.turn_start = false;
                row.timestamp = None;
                row.copy_text = None;
                row.compact_fold = Some(work_id.clone());
            }
            let header = Row {
                id: work_id,
                version: tool_fingerprint(&tools, false),
                turn_start: false,
                kind: RowKind::ToolGroup {
                    summary: tool_group_summary(&tools).into(),
                    tools: Arc::new(tools),
                    auto_open: false,
                    worked_secs: (!streaming)
                        .then(|| {
                            entry
                                .duration_ms
                                .filter(|&ms| ms > 0)
                                .map(|ms| (ms / 1000).max(1))
                        })
                        .flatten(),
                    compact_shell: true,
                },
                entry_id: entry.id.clone().into(),
                timestamp: None,
                copy_text: None,
                compact_fold: None,
            };
            let pos = compact_group_pos.unwrap_or(rows.len());
            for (i, row) in inner.into_iter().enumerate() {
                rows.insert(pos + i, row);
            }
            rows.insert(pos, header);
        }
    } else {
        flush_group(
            &mut rows,
            &mut pending_group,
            &mut group_ix,
            group_last_part_ix,
        );
    }

    if let Some(first) = rows.first_mut() {
        first.turn_start = true;
    }

    if !streaming
        && let Some(last) = rows.last_mut()
        && !matches!(
            last.kind,
            RowKind::ForkMarker { .. } | RowKind::SwitchMarker { .. }
        )
    {
        last.timestamp = Some(entry.created_at);
        last.copy_text = assistant_copy_text(entry);
        last.version ^= 1 << 62;
    }
    rows
}

fn is_compact_work_part(ix: usize, part: &MessagePart, reply_start: Option<usize>) -> bool {
    match part {
        MessagePart::Tool { .. } => true,
        MessagePart::Reasoning { text, .. } => !text.trim().is_empty(),
        MessagePart::Text { text, .. } => {
            !text.trim().is_empty() && reply_start.is_none_or(|start| ix < start)
        }
        _ => false,
    }
}

fn frame_stats_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED
        .get_or_init(|| std::env::var("SPACE_FRAME_STATS").is_ok_and(|v| !v.is_empty() && v != "0"))
}

const FRAME_STATS_WINDOW: usize = 240;

pub(crate) fn record_view_frame(view: &'static str) -> bool {
    if !frame_stats_enabled() {
        return false;
    }
    thread_local! {
        static COUNTERS: RefCell<HashMap<&'static str, (Instant, u64)>> = RefCell::default();
    }
    COUNTERS.with(|counters| {
        let mut counters = counters.borrow_mut();
        let (start, frames) = counters.entry(view).or_insert_with(|| (Instant::now(), 0));
        *frames += 1;
        let elapsed = start.elapsed().as_secs_f64();
        if elapsed >= 1.0 {
            tracing::warn!(
                view,
                frames_per_second = *frames as f64 / elapsed,
                "view render cadence"
            );
            *start = Instant::now();
            *frames = 0;
            return true;
        }
        false
    })
}

fn render_cache_disabled() -> bool {
    static DISABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *DISABLED.get_or_init(|| {
        std::env::var("SPACE_NO_RENDER_CACHE").is_ok_and(|v| !v.is_empty() && v != "0")
    })
}

fn record_live_frame_us(us: u64) {
    thread_local! {
        static SAMPLES: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
    }
    SAMPLES.with(|s| {
        let mut s = s.borrow_mut();
        s.push(us);
        if s.len() >= FRAME_STATS_WINDOW {
            s.sort_unstable();
            let p50 = s[s.len() / 2];
            let p95 = s[s.len() * 95 / 100];
            let max = *s.last().unwrap();
            tracing::warn!(
                n = s.len(),
                p50_us = p50,
                p95_us = p95,
                max_us = max,
                "live-row render cost"
            );
            s.clear();
        }
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseOutcome {
    Incremental {
        parsed_bytes: usize,

        stable_prefix_blocks: usize,
    },

    Cached,

    Handoff,

    Full,
}

pub fn parse_for_row(
    streaming: bool,
    key: &str,
    text: &str,
    live_parsers: &mut HashMap<String, IncrementalParser>,
    tree_cache: &mut HashMap<String, (usize, Arc<BlockTree>)>,
) -> (Arc<BlockTree>, ParseOutcome) {
    if streaming {
        let parser = live_parsers.entry(key.to_string()).or_default();
        parser.set_text(text);
        (
            Arc::new(parser.display_tree()),
            ParseOutcome::Incremental {
                parsed_bytes: parser.last_parse_bytes(),
                stable_prefix_blocks: parser.stable_prefix_blocks(),
            },
        )
    } else {
        if let Some((len, tree)) = tree_cache.get(key)
            && *len == text.len()
        {
            return (tree.clone(), ParseOutcome::Cached);
        }

        let (tree, outcome) = match live_parsers.remove(key) {
            Some(parser) if parser.source() == text => {
                (Arc::new(parser.tree().clone()), ParseOutcome::Handoff)
            }
            _ => (Arc::new(parse_full(text)), ParseOutcome::Full),
        };
        tree_cache.insert(key.to_string(), (text.len(), tree.clone()));
        (tree, outcome)
    }
}

fn part_prefix(id: &str) -> &str {
    id.rsplit_once('.').map(|(p, _)| p).unwrap_or(id)
}

pub fn top_gap_for(prev: Option<&Row>, row: &Row) -> f32 {
    if matches!(row.kind, RowKind::User { .. })
        && prev.is_some_and(|prev| matches!(prev.kind, RowKind::SwitchMarker { .. }))
    {
        return USER_CAPTION_GAP;
    }
    if row.turn_start {
        return Theme::SPACE_LG;
    }
    let is_md = |k: &RowKind| matches!(k, RowKind::Markdown { .. } | RowKind::LiveMarkdown { .. });
    let same_part_markdown = prev.is_some_and(|p| {
        is_md(&p.kind) && is_md(&row.kind) && part_prefix(&p.id) == part_prefix(&row.id)
    });
    if same_part_markdown {
        render::MD_BLOCK_GAP
    } else if matches!(row.kind, RowKind::ToolGroup { .. })
        || prev.is_some_and(|row| matches!(row.kind, RowKind::ToolGroup { .. }))
    {
        Theme::SPACE_MD
    } else {
        Theme::SPACE_SM
    }
}

pub fn diff_rows(old: &[Row], new: &[Row]) -> Option<(Range<usize>, usize)> {
    let eq = |a: &Row, b: &Row| a.id == b.id && a.version == b.version;
    let mut prefix = 0usize;
    let max_prefix = old.len().min(new.len());
    while prefix < max_prefix && eq(&old[prefix], &new[prefix]) {
        prefix += 1;
    }
    if prefix == old.len() && prefix == new.len() {
        return None;
    }
    let mut suffix = 0usize;
    let max_suffix = (old.len() - prefix).min(new.len() - prefix);
    while suffix < max_suffix && eq(&old[old.len() - 1 - suffix], &new[new.len() - 1 - suffix]) {
        suffix += 1;
    }
    Some((prefix..old.len() - suffix, new.len() - suffix - prefix))
}

pub fn tool_group_summary(tools: &[ToolItem]) -> String {
    #[cfg(test)]
    FORBID_ROW_PREPARATION
        .with(|forbidden| assert!(!forbidden.get(), "tool summary formatting ran on UI thread"));
    let pairs: Vec<(ToolCall, bool)> = tools
        .iter()
        .filter(|t| t.kind == ToolItemKind::Call)
        .map(|t| (t.call.clone(), t.is_error))
        .collect();
    let thoughts = tools
        .iter()
        .filter(|t| t.kind == ToolItemKind::Thought)
        .count();
    let notes = tools
        .iter()
        .filter(|t| t.kind == ToolItemKind::Note)
        .count();

    let base = if pairs.is_empty() {
        String::new()
    } else {
        space_proto::view::tool_group_summary(&pairs)
    };

    let mut segments: Vec<String> = Vec::new();
    match thoughts {
        0 => {}
        1 => segments.push("thought process".into()),
        n => segments.push(format!("thought {n} times")),
    }
    match notes {
        0 => {}
        1 => segments.push("wrote a note".into()),
        n => segments.push(format!("wrote {n} notes")),
    }
    if !base.is_empty() {
        segments.push(base);
    }
    let mut summary = segments.join(" · ");

    if let Some(first) = summary.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    summary
}

fn tool_group_title(text: SharedString, shimmer_phase: Option<f32>, theme: &Theme) -> AnyElement {
    let Some(shimmer_phase) = shimmer_phase else {
        return text.into_any_element();
    };

    let overlay_text = text.clone();
    let overlay_font = gpui::font(theme.font_sans_fixed.clone());
    let base = theme.text_muted;
    let peak = theme.text;
    let overlay = canvas(
        move |bounds, window, _| {
            let probe = window.text_system().shape_line(
                overlay_text.clone(),
                px(TOOL_LABEL_SIZE),
                &[TextRun {
                    len: overlay_text.len(),
                    font: overlay_font.clone(),
                    color: peak,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                }],
                None,
            );
            let text_width = f32::from(probe.width()).min(f32::from(bounds.size.width));
            let strip_count = (text_width / TOOL_GROUP_SHIMMER_STRIP_WIDTH).ceil() as usize;
            let mut strips = Vec::with_capacity(strip_count);
            for ix in 0..strip_count {
                let left = ix as f32 * TOOL_GROUP_SHIMMER_STRIP_WIDTH;
                let right = ((ix + 1) as f32 * TOOL_GROUP_SHIMMER_STRIP_WIDTH).min(text_width);
                let x = (left + right) * 0.5 / text_width.max(1.0);
                let amount = tool_title_shimmer_amount(x, shimmer_phase);
                if amount <= 0.001 {
                    continue;
                }
                let line = window.text_system().shape_line(
                    overlay_text.clone(),
                    px(TOOL_LABEL_SIZE),
                    &[TextRun {
                        len: overlay_text.len(),
                        font: overlay_font.clone(),
                        color: motion::mix(base, peak, amount),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    }],
                    None,
                );
                strips.push((left, right, line));
            }
            strips
        },
        move |bounds, strips, window, cx| {
            for (left, right, line) in strips {
                let mask = ContentMask {
                    bounds: Bounds {
                        origin: point(bounds.origin.x + px(left), bounds.origin.y),
                        size: size(px(right - left), bounds.size.height),
                    },
                };
                window.with_content_mask(Some(mask), |window| {
                    let line_height = px(TOOL_LABEL_LINE_HEIGHT);
                    let _ = line.paint(
                        bounds.origin,
                        line_height,
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    );
                });
            }
        },
    )
    .absolute()
    .inset_0();
    div()
        .relative()
        .h_full()
        .min_w_0()
        .flex_1()
        .overflow_hidden()
        .child(text)
        .child(overlay)
        .into_any_element()
}

pub use space_proto::view::{single_line, tool_chip_content};

pub fn chips_height(count: usize) -> f32 {
    if count == 0 {
        return 0.0;
    }
    CHIPS_TOP_PAD + count as f32 * CHIP_HEIGHT + (count as f32 - 1.0) * CHIP_GAP
}

pub fn detail_height(detail: &ToolDetail) -> f32 {
    let body = match detail {
        ToolDetail::Output {
            lines,
            truncated_by,
        } => {
            let rows = lines.len() + usize::from(*truncated_by > 0);
            rows as f32 * OUTPUT_LINE_HEIGHT + OUTPUT_BODY_PAD
        }
        ToolDetail::Thought {
            lines,
            truncated_by,
        } => {
            let rows = lines.len() + usize::from(*truncated_by > 0);
            rows as f32 * OUTPUT_LINE_HEIGHT + OUTPUT_BODY_PAD
        }
        ToolDetail::Diff { file, .. } => crate::changes::body_height(file),
        ToolDetail::Stats { stats } => stats.len() as f32 * OUTPUT_LINE_HEIGHT + OUTPUT_BODY_PAD,
    };
    DETAIL_SEPARATOR + body
}

const TOOL_IMAGE_HEIGHT: f32 = 220.0;
const TOOL_IMAGE_MAX_WIDTH: f32 = 560.0;
const TOOL_IMAGE_PAD: f32 = 8.0;

const TOOL_IMAGE_STRIP_HEIGHT: f32 = DETAIL_SEPARATOR + TOOL_IMAGE_HEIGHT + 2.0 * TOOL_IMAGE_PAD;

struct ImageMenu {
    path: String,
    devices: Vec<String>,

    chat_image: Option<(String, &'static str)>,
    position: Point<Pixels>,
    active: Option<usize>,
}

fn chip_has_images(tool: &ToolItem) -> bool {
    !tool.images.is_empty() && !is_spawn_link(tool)
}

pub const FLAVOUR_WORDS: [&str; 21] = [
    "Thinking",
    "Reading",
    "Understanding",
    "Analyzing",
    "Reasoning",
    "Considering",
    "Evaluating",
    "Comparing",
    "Researching",
    "Planning",
    "Structuring",
    "Drafting",
    "Composing",
    "Refining",
    "Verifying",
    "Reviewing",
    "Summarizing",
    "Organizing",
    "Reflecting",
    "Deliberating",
    "Processing",
];
pub const FLAVOUR_ROTATE_SECS: i64 = 7;

pub fn flavour_word(seed: u64, elapsed_secs: i64) -> &'static str {
    let step = (elapsed_secs.max(0) / FLAVOUR_ROTATE_SECS) as u64;
    FLAVOUR_WORDS[((seed.wrapping_add(step)) % FLAVOUR_WORDS.len() as u64) as usize]
}

pub fn flavour_seed(chat_id: &str) -> u64 {
    fnv1a(chat_id.as_bytes())
}

pub fn sending_bridge(
    send_started: Option<chrono::DateTime<chrono::Utc>>,
    turn_started: Option<chrono::DateTime<chrono::Utc>>,
) -> bool {
    match (send_started, turn_started) {
        (Some(send), Some(turn)) => turn <= send,
        (Some(_), None) => true,
        (None, _) => false,
    }
}

pub fn format_elapsed(secs: i64) -> String {
    let secs = secs.max(0);
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3_600 {
        format!("{}m {}s", secs / 60, secs % 60)
    } else if secs < 86_400 {
        format!("{}h {}m", secs / 3_600, (secs % 3_600) / 60)
    } else {
        format!("{}d {}h", secs / 86_400, (secs % 86_400) / 3_600)
    }
}

fn worked_for_label(secs: i64) -> String {
    format!("Worked for {}", format_elapsed(secs))
}

fn compact_work_title(
    summary: SharedString,
    worked: SharedString,
    t: f32,
    shimmer_phase: Option<f32>,
    theme: &Theme,
) -> AnyElement {
    if t >= 1.0 {
        return tool_group_title(worked, None, theme);
    }
    if t <= 0.0 {
        return tool_group_title(summary, shimmer_phase, theme);
    }
    div()
        .relative()
        .min_w_0()
        .w_full()
        .h(px(TOOL_LABEL_LINE_HEIGHT))
        .child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .top_0()
                .h(px(TOOL_LABEL_LINE_HEIGHT))
                .flex()
                .items_center()
                .overflow_hidden()
                .opacity(1.0 - t)
                .child(tool_group_title(summary, None, theme)),
        )
        .child(
            div()
                .relative()
                .top(px(4.0 * (1.0 - t)))
                .h(px(TOOL_LABEL_LINE_HEIGHT))
                .flex()
                .items_center()
                .overflow_hidden()
                .opacity(t)
                .child(tool_group_title(worked, None, theme)),
        )
        .into_any_element()
}

struct HighlightEntry {
    key: DocumentHighlightKey,
    document: Option<Weak<space_syntax::HighlightedDocument>>,
    _task: Option<Task<()>>,
}

#[derive(Default)]
struct HighlightStore {
    entries: HashMap<(SharedString, usize), HighlightEntry>,
    cache: SyntaxHighlightCache,
}

impl HighlightStore {
    fn request(
        &mut self,
        row_id: SharedString,
        block_ix: usize,
        lang: Lang,
        code: &str,
        cx: &mut Context<Transcript>,
    ) -> Option<Arc<space_syntax::HighlightedDocument>> {
        let slot_key = (row_id.clone(), block_ix);
        let document_key = DocumentHighlightKey::new(lang, code);
        if let Some(entry) = self.entries.get(&slot_key)
            && entry.key == document_key
        {
            let document = entry.document.as_ref()?;
            if let Some(document) = document.upgrade() {
                return Some(document);
            }
        }
        if let Some(document) = self.cache.get(&document_key) {
            self.entries.insert(
                slot_key,
                HighlightEntry {
                    key: document_key,
                    document: Some(Arc::downgrade(&document)),
                    _task: None,
                },
            );
            return Some(document);
        }
        let code = code.to_string();
        let source_bytes = code.len();
        let task = cx.spawn(async move |this, cx| {
            let started = Instant::now();
            let document = cx
                .background_executor()
                .spawn(async move {
                    space_syntax::highlight(space_syntax::HighlightRequest {
                        source: &code,
                        path: None,
                        fence_tag: Some(match lang {
                            Lang::Rust => "rust",
                            Lang::JavaScript => "javascript",
                            Lang::Jsx => "jsx",
                            Lang::TypeScript => "typescript",
                            Lang::Tsx => "tsx",
                            Lang::Python => "python",
                            Lang::Go => "go",
                            Lang::Json => "json",
                            Lang::Jsonc => "jsonc",
                            Lang::Bash => "bash",
                            Lang::Toml => "toml",
                            Lang::Markdown => "markdown",
                            Lang::Html => "html",
                            Lang::Css => "css",
                            Lang::Yaml => "yaml",
                            Lang::C => "c",
                            Lang::Cpp => "cpp",
                            Lang::CSharp => "csharp",
                            Lang::Java => "java",
                            Lang::Kotlin => "kotlin",
                            Lang::Swift => "swift",
                            Lang::Ruby => "ruby",
                            Lang::Php => "php",
                            Lang::Sql => "sql",
                            Lang::Lua => "lua",
                            Lang::Luau => "luau",
                            Lang::Dockerfile => "dockerfile",
                            Lang::Nix => "nix",
                            Lang::Make => "make",
                        }),
                    })
                    .ok()
                })
                .await;
            this.update(cx, |transcript, cx| {
                if let Some(document) = document {
                    let document = Arc::new(document);
                    let retained = transcript
                        .highlights
                        .cache
                        .insert(document_key, document.clone());
                    if let Some(entry) = transcript.highlights.entries.get_mut(&slot_key)
                        && entry.key == document_key
                    {
                        tracing::debug!(
                            language = ?lang,
                            source_bytes,
                            spans = document.lines.iter().map(Vec::len).sum::<usize>(),
                            elapsed_us = started.elapsed().as_micros() as u64,
                            "syntax highlight ready"
                        );
                        entry.document = retained.then(|| Arc::downgrade(&document));
                        cx.notify();
                    }
                }
            })
            .ok();
        });
        self.entries.insert(
            (row_id, block_ix),
            HighlightEntry {
                key: document_key,
                document: None,
                _task: Some(task),
            },
        );
        None
    }
}

#[derive(Default)]
pub(crate) struct TranscriptPreparation {
    entries: Vec<SessionMessageEntry>,
    cache: HashMap<String, Arc<Vec<Row>>>,
    live_parsers: HashMap<String, IncrementalParser>,
    tree_cache: HashMap<String, (usize, Arc<BlockTree>)>,
    baseline: Option<space_doc::TranscriptBaseline>,
}

pub(crate) struct PreparedTranscript {
    pub(crate) rows: HashMap<String, Arc<Vec<Row>>>,
    pub(crate) historical: HashMap<String, Vec<Row>>,
    fully_historical: HashSet<String>,
    pub(crate) navigation_baseline: Arc<space_doc::TranscriptBaseline>,
    pub(crate) bytes: usize,
}

impl TranscriptPreparation {
    pub(crate) fn prepare(
        &mut self,
        update: &space_doc::TranscriptUpdate,
    ) -> Result<Arc<PreparedTranscript>, space_doc::TranscriptDesync> {
        match &update.frame {
            space_doc::TranscriptFrame::Reset { .. } => {
                self.cache.clear();
                self.tree_cache.clear();
                self.live_parsers.clear();
            }
            space_doc::TranscriptFrame::Delta {
                upsert,
                append,
                remove,
                ..
            } => {
                if !upsert.is_empty() {
                    self.tree_cache.clear();
                }
                for id in upsert
                    .iter()
                    .map(|u| &u.entry.id)
                    .chain(append.iter().map(|a| &a.entry))
                    .chain(remove.iter())
                {
                    self.cache.remove(id);
                }
            }
        }
        space_doc::apply_transcript_frame(&mut self.entries, update.frame.clone())?;
        if let Some(baseline) = &update.replay_baseline {
            self.baseline = Some(baseline.clone());
        }
        let mut rows = HashMap::new();
        let mut historical = HashMap::new();
        let mut fully_historical = HashSet::new();
        let mut bytes = 0;
        for entry in &self.entries {
            let built = if let Some(rows) = self.cache.get(&entry.id) {
                rows.clone()
            } else {
                let streaming = entry.status == Some(MessageStatus::Streaming);
                let built = Arc::new(rows_for_entry(entry, false, false, &mut |key, text| {
                    parse_for_row(
                        streaming,
                        key,
                        text,
                        &mut self.live_parsers,
                        &mut self.tree_cache,
                    )
                    .0
                }));
                self.cache.insert(entry.id.clone(), built.clone());
                built
            };
            rows.insert(entry.id.clone(), built);
            if self.baseline.as_ref().is_some_and(|b| b.covers(entry)) {
                fully_historical.insert(entry.id.clone());
            }
            if let Some(baseline) = &self.baseline
                && !fully_historical.contains(&entry.id)
                && let Some(prefix) = baseline.historical_entry(entry)
            {
                historical.insert(
                    entry.id.clone(),
                    rows_for_entry(&prefix, false, false, &mut |_, text| {
                        Arc::new(parse_full(text))
                    }),
                );
            }
            bytes += std::mem::size_of::<SessionMessageEntry>()
                + entry.id.len()
                + entry
                    .parts
                    .iter()
                    .map(|part| std::mem::size_of::<MessagePart>() + part.byte_len())
                    .sum::<usize>();
        }
        self.cache.retain(|id, _| rows.contains_key(id));
        Ok(Arc::new(PreparedTranscript {
            rows,
            historical,
            fully_historical,
            bytes,
            navigation_baseline: Arc::new(space_doc::TranscriptBaseline::capture(&self.entries)),
        }))
    }
}

struct CachedRows {
    fingerprint: u64,
    rows: Vec<Row>,
}

#[derive(Default, Clone, Copy)]
struct FoldState {
    open: Option<bool>,

    epoch: usize,

    from: f32,

    toggled_at: Option<Instant>,
    disclosure_at: Option<Instant>,

    duration_ms: u64,

    user_expansion_height: f32,
}

#[derive(Default)]
struct ToolGroupReveal {
    header_started_at: Option<Instant>,
    starts: Vec<Option<Instant>>,

    shimmer_started_at: Option<Instant>,
    rendered_open: Option<bool>,
    rendered_height: f32,
}

fn tool_row_reveal_progress(start: Option<Instant>, now: Instant, reduce_motion: bool) -> f32 {
    let Some(start) = start.filter(|_| !reduce_motion) else {
        return 1.0;
    };
    let elapsed = now.checked_duration_since(start).unwrap_or_default();
    let raw = elapsed.as_secs_f32() / TOOL_ROW_REVEAL.total().as_secs_f32();
    TOOL_ROW_REVEAL.curve.eval(raw)
}

fn tool_connector_reveal_progress(
    start: Option<Instant>,
    now: Instant,
    reduce_motion: bool,
) -> f32 {
    let Some(start) = start.filter(|_| !reduce_motion) else {
        return 1.0;
    };
    let elapsed = now.checked_duration_since(start).unwrap_or_default();
    let raw = elapsed.as_secs_f32() / TOOL_CONNECTOR_REVEAL.total().as_secs_f32();
    TOOL_CONNECTOR_REVEAL.curve.eval(raw)
}

fn tool_connector_parts(progress: f32, has_predecessor: bool) -> (f32, f32) {
    let progress = progress.clamp(0.0, 1.0);
    let (incoming_start, incoming_end, branch_start) = if has_predecessor {
        (0.45, 0.72, 0.68)
    } else {
        (0.0, 0.62, 0.58)
    };
    let incoming = ((progress - incoming_start) / (incoming_end - incoming_start)).clamp(0.0, 1.0);
    let branch = ((progress - branch_start) / (1.0 - branch_start)).clamp(0.0, 1.0);
    (incoming, branch)
}

fn tool_connector_continuation(next_progress: Option<f32>) -> f32 {
    next_progress
        .map(|progress| (progress / 0.45).clamp(0.0, 1.0))
        .unwrap_or(0.0)
}

fn activity_branch_points(progress: f32) -> Vec<Point<f32>> {
    let mut path: Vec<_> = (0..=24)
        .map(|step| {
            let t = step as f32 / 24.0;
            point(
                ACTIVITY_BEND_RADIUS * t * t,
                ACTIVITY_BEND_RADIUS * (2.0 * t - t * t),
            )
        })
        .collect();
    path.push(point(
        ACTIVITY_BRANCH_END_X - ACTIVITY_TRUNK_X,
        ACTIVITY_BEND_RADIUS,
    ));
    if progress >= 1.0 {
        return path;
    }
    let lengths: Vec<_> = path
        .windows(2)
        .map(|pair| (pair[1].x - pair[0].x).hypot(pair[1].y - pair[0].y))
        .collect();
    let mut remaining = lengths.iter().sum::<f32>() * progress.clamp(0.0, 1.0);
    let mut visible = vec![path[0]];
    for (pair, length) in path.windows(2).zip(lengths) {
        if remaining <= 0.0 {
            break;
        }
        let t = (remaining / length).min(1.0);
        visible.push(point(
            motion::lerp(pair[0].x, pair[1].x, t),
            motion::lerp(pair[0].y, pair[1].y, t),
        ));
        remaining -= length;
    }
    visible
}

fn tool_disclosure_progress(open: bool, fold: FoldState, now: Instant) -> f32 {
    let Some(start) = fold.disclosure_at else {
        return if open { 1.0 } else { 0.0 };
    };
    let raw = now
        .checked_duration_since(start)
        .unwrap_or_default()
        .as_secs_f32()
        / TOOL_FOLD.total().as_secs_f32();
    let progress = TOOL_FOLD.curve.eval(raw);
    if open { progress } else { 1.0 - progress }
}

fn compact_body_height(fold: FoldState, total: f32, reduce_motion: bool, now: Instant) -> f32 {
    let target = if fold.open.unwrap_or(false) {
        total
    } else {
        0.0
    };
    let Some(at) = fold.toggled_at.filter(|_| !reduce_motion) else {
        return target;
    };
    let t = TOOL_FOLD
        .curve
        .eval(now.saturating_duration_since(at).as_secs_f32() / TOOL_FOLD.total().as_secs_f32());
    motion::lerp(fold.from, target, t)
}

fn compact_fold_geometry(
    rows: &[Row],
    heights: &HashMap<SharedString, Rc<Cell<f32>>>,
    work_id: &SharedString,
    ix: usize,
) -> (f32, f32, f32) {
    let mut start = ix;
    while start > 0 && rows[start - 1].compact_fold.as_ref() == Some(work_id) {
        start -= 1;
    }
    let mut prefix = 0.0;
    let mut own = 0.0;
    let mut total = 0.0;
    for (j, row) in rows.iter().enumerate().skip(start) {
        if row.compact_fold.as_ref() != Some(work_id) {
            break;
        }
        let height = heights.get(&row.id).map_or(0.0, |cell| cell.get());
        if j < ix {
            prefix += height;
        } else if j == ix {
            own = height;
        }
        total += height;
    }
    (prefix, own, total)
}

fn tool_title_shimmer_amount(x: f32, phase: f32) -> f32 {
    let primary_center = -2.5 + phase.clamp(0.0, 1.0) * 6.0;
    (-2..=2)
        .map(|copy| primary_center + copy as f32 * 3.0)
        .map(|center| (1.0 - (x - center).abs() / TOOL_GROUP_SHIMMER_HALF_WIDTH).clamp(0.0, 1.0))
        .fold(0.0, f32::max)
}

fn tool_title_shimmer_phase(start: Instant, now: Instant) -> f32 {
    let elapsed = now.checked_duration_since(start).unwrap_or_default();
    (elapsed.as_secs_f32() / TOOL_GROUP_SHIMMER_DURATION.as_secs_f32()).fract()
}

struct UserCollapseScroll {
    started_at: Instant,
    duration_ms: u64,
    height_delta: f32,
    row_ix: usize,
    initial_top: f32,
    target_top: f32,
}

#[derive(Clone, Debug)]
struct OwnTurnAnchor {
    chat_id: String,
    message_id: SharedString,

    held: bool,

    positioned: bool,

    seen_prompt: bool,
}

impl OwnTurnAnchor {
    fn released_for_restore(mut self) -> Self {
        self.held = false;
        self.positioned = false;
        self.seen_prompt = true;
        self
    }

    fn observe_prompt(&mut self, exists: bool) -> bool {
        if exists {
            self.seen_prompt = true;
        }
        exists || !self.seen_prompt
    }
}

#[derive(Default)]
struct PendingQueuedTurns {
    items: VecDeque<(String, SharedString)>,
}

impl PendingQueuedTurns {
    fn register(&mut self, chat_id: String, message_id: String) {
        self.items
            .retain(|(chat, id)| chat != &chat_id || id.as_ref() != message_id);
        self.items
            .push_back((chat_id, SharedString::from(message_id)));
        while self.items.len() > MAX_PENDING_QUEUED_TURNS {
            self.items.pop_front();
        }
    }

    fn take_latest_materialized(&mut self, chat_id: &str, rows: &[Row]) -> Option<String> {
        let mut latest = None;
        self.items.retain(|(chat, message_id)| {
            let materialized = chat == chat_id
                && rows
                    .iter()
                    .any(|row| row.turn_start && row.entry_id == message_id.as_ref());
            if materialized {
                latest = Some(message_id.to_string());
            }
            !materialized
        });
        latest
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.items.len()
    }
}

#[derive(Clone, Debug)]
struct ViewportAnchor {
    row_id: SharedString,
    entry_id: SharedString,
    fallback_ix: usize,
    offset_in_row: Pixels,
}

impl ViewportAnchor {
    fn capture(rows: &[Row], scroll_top: ListOffset) -> Option<Self> {
        let fallback_ix = scroll_top.item_ix.min(rows.len().checked_sub(1)?);
        let row = &rows[fallback_ix];
        Some(Self {
            row_id: row.id.clone(),
            entry_id: row.entry_id.clone(),
            fallback_ix,
            offset_in_row: scroll_top.offset_in_item,
        })
    }

    fn resolve_exact(&self, rows: &[Row]) -> Option<ListOffset> {
        let item_ix = rows.iter().position(|row| row.id == self.row_id)?;
        Some(ListOffset {
            item_ix,
            offset_in_item: self.offset_in_row,
        })
    }

    fn resolve(&self, rows: &[Row]) -> Option<ListOffset> {
        if let Some(offset) = self.resolve_exact(rows) {
            return Some(offset);
        }

        let item_ix = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| row.entry_id == self.entry_id)
            .min_by_key(|(ix, _)| ix.abs_diff(self.fallback_ix))
            .map(|(ix, _)| ix)
            .unwrap_or_else(|| self.fallback_ix.min(rows.len().saturating_sub(1)));
        (!rows.is_empty()).then_some(ListOffset {
            item_ix,
            offset_in_item: px(0.0),
        })
    }
}

#[derive(Clone, Debug)]
enum SavedViewport {
    FollowTail,
    Anchored {
        anchor: ViewportAnchor,
        distance_from_bottom: f32,

        own_turn: Option<OwnTurnAnchor>,
    },
}

struct RestoredViewport {
    offset: ListOffset,
    distance_from_bottom: f32,
    own_turn: Option<OwnTurnAnchor>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ViewportFinalizeToken {
    generation: u64,
    layout_revision: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TranscriptReplayState {
    Pending,
    Empty,
    Populated,
}

impl TranscriptReplayState {
    fn authoritative_empty(self) -> bool {
        self == Self::Empty
    }

    fn allows_fallback(self) -> bool {
        self == Self::Populated
    }
}

impl ViewportFinalizeToken {
    fn still_current(self, generation: u64) -> bool {
        self.generation == generation
    }

    fn layout_settled(self, layout_revision: u64) -> bool {
        self.layout_revision == layout_revision
    }
}

impl SavedViewport {
    fn capture(
        rows: &[Row],
        scroll_top: ListOffset,
        pinned: bool,
        distance_from_bottom: f32,
        own_turn: Option<&OwnTurnAnchor>,
    ) -> Option<Self> {
        if rows.is_empty() {
            return None;
        }
        if pinned {
            return Some(Self::FollowTail);
        }
        Some(Self::Anchored {
            anchor: ViewportAnchor::capture(rows, scroll_top)?,
            distance_from_bottom,
            own_turn: own_turn.cloned(),
        })
    }

    fn resolve(&self, rows: &[Row], allow_fallback: bool) -> Option<RestoredViewport> {
        let Self::Anchored {
            anchor,
            distance_from_bottom,
            own_turn,
        } = self
        else {
            return None;
        };
        let offset = if allow_fallback {
            anchor.resolve(rows)?
        } else {
            anchor.resolve_exact(rows)?
        };
        let own_turn = own_turn
            .clone()
            .filter(|turn| {
                rows.iter()
                    .any(|row| row.turn_start && row.entry_id == turn.message_id)
            })
            .map(OwnTurnAnchor::released_for_restore);
        Some(RestoredViewport {
            offset,
            distance_from_bottom: *distance_from_bottom,
            own_turn,
        })
    }
}

#[derive(Default)]
struct SavedViewportCache {
    by_chat: HashMap<String, SavedViewport>,
    recency: VecDeque<String>,
}

impl SavedViewportCache {
    fn insert(&mut self, chat_id: String, viewport: SavedViewport) {
        if self.by_chat.contains_key(&chat_id) {
            self.recency.retain(|candidate| candidate != &chat_id);
        }
        self.recency.push_back(chat_id.clone());
        self.by_chat.insert(chat_id, viewport);
        while self.by_chat.len() > MAX_SAVED_VIEWPORTS {
            let Some(evicted) = self.recency.pop_front() else {
                break;
            };
            self.by_chat.remove(&evicted);
        }
    }

    fn get_cloned_and_touch(&mut self, chat_id: &str) -> Option<SavedViewport> {
        let viewport = self.by_chat.get(chat_id).cloned()?;
        self.recency.retain(|candidate| candidate != chat_id);
        self.recency.push_back(chat_id.to_string());
        Some(viewport)
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.by_chat.len()
    }
}

pub struct Transcript {
    state: Entity<AppState>,
    list: ListState,
    rows: Vec<Row>,
    last_source: Option<(Option<String>, TranscriptReplayState, u64)>,
    chat_id: Option<String>,

    retain_on_deselect: bool,

    doc_override: Option<String>,

    doc_live: bool,

    loading: Option<crate::state::TranscriptLoading>,
    loader_shown: bool,
    loader_delay: Option<Task<()>>,

    saved_viewports: SavedViewportCache,

    pending_viewport: Option<SavedViewport>,

    viewport_generation: u64,

    viewport_finalize_pending: bool,
    viewport_finalize_scheduled: bool,

    viewport_layout_revision: u64,

    land_end_pending: bool,
    row_cache: HashMap<String, CachedRows>,
    live_parsers: HashMap<String, IncrementalParser>,
    tree_cache: HashMap<String, (usize, Arc<BlockTree>)>,
    folds: HashMap<SharedString, FoldState>,

    tool_group_reveals: HashMap<SharedString, ToolGroupReveal>,
    last_replay_baseline: Option<Arc<space_doc::TranscriptBaseline>>,

    historical_markdown: HashMap<SharedString, Row>,

    tool_details: HashMap<SharedString, FoldState>,

    user_folds: HashMap<SharedString, FoldState>,

    user_heights: HashMap<SharedString, Rc<Cell<f32>>>,

    user_hold_task: Option<Task<()>>,
    user_hold_token: u64,
    user_collapse_scroll: Option<UserCollapseScroll>,

    user_collapse_scroll_scheduled: bool,

    veils: HashMap<SharedString, Rc<RefCell<RowVeil>>>,

    veil_baseline: std::collections::HashSet<SharedString>,

    veil_attach_pending: bool,

    render_cache: Rc<RefCell<RenderCache>>,
    workspace_link: Option<render::LinkUi>,

    file_link_roots: (
        u64,
        HashMap<SharedString, Rc<Vec<crate::workspace_links::FileLinkRoot>>>,
    ),

    inline_code_links: crate::markdown::inline_code_links::InlineCodeLinkCache,
    rendered_rows: HashSet<SharedString>,

    typography_generation: u32,
    content_width: f32,

    right_reserve: f32,

    code_fences_generation: u64,

    math_generation: u64,

    compact_mode: bool,

    compact_live_entries: HashSet<SharedString>,

    compact_last_elapsed: HashMap<String, i64>,

    compact_worked_fade_at: HashMap<SharedString, Instant>,

    compact_fold_heights: HashMap<SharedString, Rc<Cell<f32>>>,

    compact_fold_settle: Option<Task<()>>,
    highlights: HighlightStore,
    show_jump_button: bool,

    last_scroll_distance: f32,

    pinned: bool,

    input_escaped: bool,

    list_took_input: bool,

    own_turn: Option<OwnTurnAnchor>,

    pending_queued_turns: PendingQueuedTurns,

    own_turn_kick: bool,

    own_turn_scheduled: bool,

    own_turn_last_tick: Option<Instant>,
    spring: StickSpring,

    spring_last_tick: Option<Instant>,

    spring_settled_at: Option<Instant>,

    spring_kick: bool,

    spring_scheduled: bool,
    scroll_anim: Option<Task<()>>,

    selection_drag_position: Option<Point<Pixels>>,

    selection_scroll_task: Option<Task<()>>,

    rail_enabled: bool,

    bottom_clearance: f32,

    rail_hover: Option<usize>,

    rail_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,

    rail_scroll: gpui::ScrollHandle,

    rail_followed: Option<(SharedString, SharedString)>,

    rail_ticks: Option<crate::rail::RailTicks>,

    rows_revision: u64,

    hovered_entry: Option<(SharedString, SharedString)>,

    copied_code: Option<(SharedString, usize)>,
    copied_clear: Option<Task<()>>,

    code_fences: HashMap<SharedString, render::CodeFenceRuntime>,

    copied_message: Option<SharedString>,
    copied_message_clear: Option<Task<()>>,

    attachment_preview: Option<crate::attachments::PreviewImage>,

    attachment_preview_focus: gpui::FocusHandle,
    attachment_preview_return_focus: Option<gpui::FocusHandle>,

    diagrams: Rc<RefCell<MermaidCache>>,

    diagram_media: Option<render::MediaUi>,

    diagram_worker: Option<Task<()>>,

    diagram_zoom: Option<crate::image_media::MediaImage>,

    tool_images: crate::tool_images::ToolImages,

    image_menu: crate::popover::Popup<ImageMenu>,
    image_menu_focus: gpui::FocusHandle,
    image_copy: Option<Task<()>>,

    attachment_loads: HashMap<crate::attachments::AttachmentKey, Task<()>>,

    reply_images: Rc<RefCell<crate::reply_images::ReplyImages>>,

    reply_image_loads: HashMap<crate::attachments::AttachmentKey, Task<()>>,

    visuals: HashMap<SharedString, Entity<crate::visuals::VisualFrame>>,

    attachment_retries: HashMap<(String, String), Task<()>>,
    _observe: Subscription,
    _text_changes: Subscription,
}

#[derive(Debug, Clone)]
pub enum TranscriptEvent {
    SignIn {
        chat_id: String,
    },

    OpenSubagent {
        chat_id: String,
        doc_id: String,
        title: String,
        frozen: bool,
    },

    OpenChat {
        chat_id: String,
    },
}

impl gpui::EventEmitter<TranscriptEvent> for Transcript {}

impl Transcript {
    pub(crate) fn set_workspace_link_handler(&mut self, handler: render::LinkUi) {
        self.workspace_link = Some(handler);
    }

    pub(crate) fn link_ui(&mut self, cx: &mut Context<Self>) -> Option<render::LinkUi> {
        let source = self
            .workspace_link
            .as_ref()
            .and_then(|link| link.source_session.clone())
            .or_else(|| self.chat_id.clone())?;
        self.link_ui_for(&SharedString::from(source), cx)
    }

    fn link_ui_for(
        &mut self,
        source_chat_id: &SharedString,
        cx: &mut Context<Self>,
    ) -> Option<render::LinkUi> {
        let roots = self.file_link_roots(source_chat_id, cx);
        let source_local = self.state.read(cx).chat_is_local(source_chat_id);
        self.workspace_link.clone().map(|mut link| {
            link.source_session = Some(source_chat_id.to_string());
            link.source_local = source_local;
            link.file_roots = Some(roots);
            link
        })
    }

    fn file_link_roots(
        &mut self,
        chat_id: &SharedString,
        cx: &gpui::App,
    ) -> Rc<Vec<crate::workspace_links::FileLinkRoot>> {
        let state = self.state.read(cx);
        let (revision, memo) = &mut self.file_link_roots;
        if *revision != state.link_roots_revision {
            *revision = state.link_roots_revision;
            memo.clear();
        }
        memo.entry(chat_id.clone())
            .or_insert_with(|| Rc::new(state.file_link_roots(chat_id)))
            .clone()
    }

    fn inline_code_tree(
        &mut self,
        tree: &Arc<BlockTree>,
        ui: Option<&render::LinkUi>,
        cx: &gpui::App,
    ) -> Arc<BlockTree> {
        let Some(ui) = ui else {
            return tree.clone();
        };
        let Some(roots) = ui.file_roots.as_deref() else {
            return tree.clone();
        };
        let revision = self.state.read(cx).link_roots_revision;
        if self.inline_code_links.set_revision(revision) {
            self.render_cache.borrow_mut().clear();
        }
        self.inline_code_links
            .linked_tree(tree, roots, ui.source_local)
    }

    fn tool_file_opener(&mut self, cx: &mut Context<Self>) -> Option<ToolFileOpener> {
        self.link_ui(cx).map(|link| ToolFileOpener { link })
    }

    pub fn new(state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        Self::build(state, None, true, cx)
    }

    pub fn for_doc(
        state: Entity<AppState>,
        doc_id: String,
        follow: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(state, Some(doc_id), follow, cx)
    }

    fn build(
        state: Entity<AppState>,
        doc_override: Option<String>,
        follow: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let alignment = if doc_override.is_some() {
            ListAlignment::Top
        } else {
            ListAlignment::Bottom
        };
        let list = ListState::new(0, alignment, px(OVERDRAW_PX));
        let weak = cx.weak_entity();
        list.set_scroll_handler(move |event: &ListScrollEvent, _window, cx| {
            weak.update(cx, |this: &mut Transcript, cx| {
                this.handle_scroll(event, cx)
            })
            .ok();
        });
        let observe = cx.observe(&state, |this: &mut Self, _, cx| {
            this.sync(cx);
            this.sync_loader(cx);
        });
        cx.on_release(|this: &mut Self, cx| {
            this.close_diagram_zoom(cx);
            crate::image_media::release_media(this.diagrams.borrow_mut().drain(), cx);
            this.tool_images.clear(cx);
        })
        .detach();
        let text_changes = cx.subscribe(
            &state,
            |this: &mut Self, state, event: &crate::state::TranscriptTextChanged, cx| {
                let doc_id = this
                    .doc_override
                    .as_deref()
                    .or_else(|| state.read(cx).selected_chat.as_deref());
                if doc_id == Some(event.doc_id.as_str()) {
                    this.sync(cx);
                }
            },
        );

        let rail_enabled = doc_override.is_none();

        let pinned = follow;
        let mut this = Self {
            state,
            list,
            rows: Vec::new(),
            last_source: None,

            chat_id: doc_override.clone(),
            retain_on_deselect: false,
            land_end_pending: doc_override.is_some() && !follow,
            doc_live: doc_override.is_some() && follow,
            loading: None,
            loader_shown: false,
            loader_delay: None,
            doc_override,
            saved_viewports: SavedViewportCache::default(),
            pending_viewport: None,
            viewport_generation: 0,
            viewport_finalize_pending: false,
            viewport_finalize_scheduled: false,
            viewport_layout_revision: 0,
            row_cache: HashMap::new(),
            live_parsers: HashMap::new(),
            tree_cache: HashMap::new(),
            folds: HashMap::new(),
            tool_group_reveals: HashMap::new(),
            last_replay_baseline: None,
            historical_markdown: HashMap::new(),
            tool_details: HashMap::new(),
            user_folds: HashMap::new(),
            user_heights: HashMap::new(),
            user_hold_task: None,
            user_hold_token: 0,
            user_collapse_scroll: None,
            user_collapse_scroll_scheduled: false,
            veils: HashMap::new(),
            veil_baseline: std::collections::HashSet::new(),
            veil_attach_pending: true,
            render_cache: Rc::new(RefCell::new(RenderCache::default())),
            workspace_link: None,
            file_link_roots: Default::default(),
            inline_code_links: Default::default(),
            rendered_rows: HashSet::new(),
            typography_generation: crate::typography::generation(cx),
            content_width: crate::settings::transcript_width(cx),
            right_reserve: 0.0,
            code_fences_generation: crate::settings::code_fences_generation(cx),
            math_generation: crate::settings::math_generation(cx),
            compact_mode: crate::settings::transcript_compact_mode(cx),
            compact_live_entries: HashSet::new(),
            compact_last_elapsed: HashMap::new(),
            compact_worked_fade_at: HashMap::new(),
            compact_fold_heights: HashMap::new(),
            compact_fold_settle: None,
            highlights: HighlightStore::default(),
            show_jump_button: false,
            last_scroll_distance: 0.0,
            pinned,
            input_escaped: false,
            list_took_input: false,
            own_turn: None,
            pending_queued_turns: PendingQueuedTurns::default(),
            own_turn_kick: false,
            own_turn_scheduled: false,
            own_turn_last_tick: None,
            spring: StickSpring::new(),
            spring_last_tick: None,
            spring_settled_at: None,
            spring_kick: false,
            spring_scheduled: false,
            scroll_anim: None,
            selection_drag_position: None,
            selection_scroll_task: None,
            rail_enabled,
            bottom_clearance: 0.0,
            rail_hover: None,
            rail_bounds: Rc::new(Cell::new(None)),
            rail_scroll: gpui::ScrollHandle::new(),
            rail_followed: None,
            rail_ticks: None,
            rows_revision: 0,
            hovered_entry: None,
            copied_code: None,
            copied_clear: None,
            code_fences: HashMap::new(),
            copied_message: None,
            copied_message_clear: None,
            attachment_preview: None,
            attachment_preview_focus: cx.focus_handle(),
            attachment_preview_return_focus: None,
            diagrams: Rc::default(),
            diagram_media: None,
            diagram_worker: None,
            diagram_zoom: None,
            tool_images: Default::default(),
            image_menu: Default::default(),
            image_menu_focus: cx.focus_handle(),
            image_copy: None,
            attachment_loads: HashMap::new(),
            reply_images: Rc::default(),
            reply_image_loads: HashMap::new(),
            visuals: HashMap::new(),
            attachment_retries: HashMap::new(),
            _observe: observe,
            _text_changes: text_changes,
        };
        this.sync(cx);
        this.sync_loader(cx);
        this
    }

    fn sync_loader(&mut self, cx: &mut Context<Self>) {
        let loading = if self.doc_override.is_some() {
            None
        } else {
            self.state
                .read(cx)
                .transcript_loading(crate::state::clock_now())
        };
        if loading == self.loading {
            return;
        }
        self.loading = loading;
        if loading.is_none() {
            self.loader_delay = None;
            if std::mem::take(&mut self.loader_shown) {
                cx.notify();
            }
        } else if self.loader_shown {
            cx.notify();
        } else if self.loader_delay.is_none() {
            self.loader_delay = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(LOADER_DELAY).await;
                this.update(cx, |this, cx| {
                    this.loader_delay = None;
                    if this.loading.is_some() {
                        this.loader_shown = true;
                        cx.notify();
                    }
                })
                .ok();
            }));
        }
    }

    fn render_loader(
        &self,
        loading: crate::state::TranscriptLoading,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use crate::state::TranscriptLoading as L;
        let theme = Theme::of(cx).clone();
        let caption = match loading {
            L::Opening => "Opening…",
            L::Syncing => "Syncing…",
            L::Reconnecting => "Reconnecting…",
            L::Offline => "Offline — this chat loads when you're back online",
        };
        let caption = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .text_size(crate::typography::ui_rems(12.0))
            .text_color(theme.text_faint)
            .when(loading == L::Offline, |row| {
                row.child(div().size(px(5.0)).rounded_full().bg(theme.warning))
            })
            .child(SharedString::from(caption));

        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .child(motion::fade_in(
                "transcript-loader",
                div()
                    .debug_selector(|| "transcript-loader".into())
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(8.0))
                    .when(loading != L::Offline, |column| {
                        column.child(crate::loaders::ring_spinner(
                            "transcript-loader",
                            20.0,
                            theme.text_muted,
                        ))
                    })
                    .child(caption),
            ))
            .into_any_element()
    }

    pub fn set_right_reserve(&mut self, reserve: f32, cx: &mut Context<Self>) {
        let reserve = reserve.max(0.0);
        if (self.right_reserve - reserve).abs() > 0.25 {
            self.right_reserve = reserve;

            self.list.remeasure();
            if self.pinned {
                self.wake_spring();
            }
            cx.notify();
        }
    }

    pub fn set_rail_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.rail_enabled != enabled {
            self.rail_enabled = enabled;
            cx.notify();
        }
    }

    pub(crate) fn rail_enabled(&self) -> bool {
        self.rail_enabled
    }

    pub fn set_bottom_clearance(&mut self, height: f32, cx: &mut Context<Self>) {
        if (self.bottom_clearance - height).abs() > 0.5 {
            self.bottom_clearance = height;
            if self.own_turn.is_some() {
                self.remeasure_last_row();
                self.own_turn_kick = true;
            }
            cx.notify();
        }
    }

    pub(crate) fn rail_hover(&self) -> Option<usize> {
        self.rail_hover
    }

    pub(crate) fn set_rail_hover(&mut self, hover: Option<usize>) {
        self.rail_hover = hover;
    }

    pub(crate) fn rail_scroll(&self) -> &gpui::ScrollHandle {
        &self.rail_scroll
    }

    pub(crate) fn rail_followed_mut(&mut self) -> &mut Option<(SharedString, SharedString)> {
        &mut self.rail_followed
    }

    pub(crate) fn rail_ticks_mut(&mut self) -> &mut Option<crate::rail::RailTicks> {
        &mut self.rail_ticks
    }

    pub(crate) fn rows_revision(&self) -> u64 {
        self.rows_revision
    }

    pub(crate) fn rail_bounds(&self) -> &Rc<Cell<Option<Bounds<Pixels>>>> {
        &self.rail_bounds
    }

    pub(crate) fn bottom_clearance(&self) -> f32 {
        self.bottom_clearance
    }

    pub(crate) fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub(crate) fn list_state(&self) -> &ListState {
        &self.list
    }

    fn remember_current_viewport(&mut self) {
        if self.pending_viewport.is_some() {
            return;
        }
        let Some(chat_id) = self.chat_id.clone() else {
            return;
        };
        let distance_from_bottom = if self.pinned {
            0.0
        } else {
            self.distance_from_bottom()
        };
        let Some(viewport) = SavedViewport::capture(
            &self.rows,
            self.list.logical_scroll_top(),
            self.pinned,
            distance_from_bottom,
            self.own_turn.as_ref(),
        ) else {
            return;
        };
        self.saved_viewports.insert(chat_id, viewport);
    }

    fn restore_pending_viewport(&mut self, replay: TranscriptReplayState) -> bool {
        if self.pending_viewport.is_none() {
            return false;
        }
        if !self.rows.is_empty()
            && let Some(restored) = self
                .pending_viewport
                .as_ref()
                .and_then(|saved| saved.resolve(&self.rows, replay.allows_fallback()))
        {
            self.pending_viewport = None;
            self.list.scroll_to(restored.offset);
            self.own_turn = restored.own_turn;
            self.own_turn_kick = self.own_turn.is_some();
            self.own_turn_last_tick = None;
            if self.own_turn.is_some() {
                self.remeasure_last_row();
            }
            self.last_scroll_distance = restored.distance_from_bottom;
            self.show_jump_button = restored.distance_from_bottom > SCROLL_BUTTON_THRESHOLD_PX;
            self.viewport_finalize_pending = true;
            return true;
        }

        if !replay.authoritative_empty() {
            return false;
        }

        self.discard_pending_viewport();
        if self.own_turn.is_none() {
            self.pinned = true;
            self.last_scroll_distance = 0.0;
            self.show_jump_button = false;
            self.list.scroll_to_end();
        }
        true
    }

    pub(crate) fn discard_pending_viewport(&mut self) {
        if self.pending_viewport.take().is_some()
            && let Some(chat_id) = self.chat_id.clone()
        {
            self.saved_viewports
                .insert(chat_id, SavedViewport::FollowTail);
        }
    }

    pub(crate) fn state_entity(&self) -> &Entity<AppState> {
        &self.state
    }

    pub(crate) fn begin_scroll_navigation(&mut self) {
        self.discard_pending_viewport();
        self.cancel_user_hold();
        self.user_collapse_scroll = None;
        self.stop_automatic_scrolling();
    }

    fn stop_automatic_scrolling(&mut self) {
        self.release_own_turn_hold();
        self.pinned = false;
        self.spring.reset();
        self.spring_last_tick = None;
        self.spring_settled_at = None;
        self.spring_kick = false;
        self.scroll_anim = None;
    }

    pub(crate) fn set_scroll_task(&mut self, task: Task<()>) {
        self.scroll_anim = Some(task);
    }

    fn release_own_turn_hold(&mut self) {
        if let Some(anchor) = self.own_turn.as_mut() {
            anchor.held = false;
        }
        self.own_turn_last_tick = None;
    }

    fn remeasure_last_row(&mut self) {
        if let Some(last) = self.rows.len().checked_sub(1) {
            self.list.remeasure_items(last..last + 1);
            self.viewport_layout_revision = self.viewport_layout_revision.wrapping_add(1);
        }
    }

    pub(crate) fn distance_from_bottom(&self) -> f32 {
        let max = f32::from(self.list.max_offset_for_scrollbar().y);
        let cur = f32::from(self.list.scroll_px_offset_for_scrollbar().y);
        (max + cur).max(0.0)
    }

    pub fn should_restick(distance: f32, previous_distance: f32) -> bool {
        distance <= STICK_THRESHOLD_PX && distance < previous_distance
    }

    fn handle_scroll(&mut self, _event: &ListScrollEvent, cx: &mut Context<Self>) {
        self.user_collapse_scroll = None;
        self.cancel_user_hold();
        self.list_took_input = true;
        let released_own_turn = self.own_turn.as_ref().is_some_and(|anchor| anchor.held);
        self.release_own_turn_hold();
        if self.own_turn.is_some() {
            self.pinned = false;
            self.spring.reset();
            self.spring_last_tick = None;
        }

        let this = cx.weak_entity();
        cx.defer(move |cx| {
            this.update(cx, |this: &mut Transcript, cx| {
                this.discard_pending_viewport();
                this.list_took_input = false;
                let escaped = std::mem::take(&mut this.input_escaped);

                if this.own_turn.is_some() {
                    let distance = this.distance_from_bottom();
                    let previous = this.last_scroll_distance;
                    this.last_scroll_distance = distance;

                    this.pinned = !escaped
                        && (distance <= AT_BOTTOM_PX || Self::should_restick(distance, previous));
                    this.spring.reset();
                    this.spring_last_tick = None;

                    let at_hold = this.own_turn_anchor_ix().is_some_and(|ix| {
                        this.list.bounds_for_item(ix).is_some_and(|bounds| {
                            f32::from(bounds.top() - this.list.viewport_bounds().top())
                                >= Self::own_send_inset(ix) - OWN_SEND_SCROLL_SLACK_PX - 2.0
                        })
                    });
                    if !released_own_turn
                        && !escaped
                        && at_hold
                        && Self::should_restick(distance, previous)
                    {
                        if let Some(anchor) = this.own_turn.as_mut() {
                            anchor.held = true;
                            anchor.positioned = false;
                        }
                        this.pinned = false;
                        this.own_turn_kick = true;
                    }
                    if this.pinned {
                        this.wake_spring();
                    }
                    this.show_jump_button = jump_visibility(this.show_jump_button, distance)
                        && !this.own_turn.as_ref().is_some_and(|a| a.held);
                    cx.notify();
                    return;
                }
                let distance = this.distance_from_bottom();
                let previous = this.last_scroll_distance;
                this.last_scroll_distance = distance;
                if escaped || (distance > previous + 1.0 && distance > AT_BOTTOM_PX) {
                    this.pinned = false;
                    this.spring.reset();
                    this.spring_last_tick = None;
                } else if distance <= AT_BOTTOM_PX || Self::should_restick(distance, previous) {
                    if !this.pinned {
                        this.pinned = true;
                        this.wake_spring();
                    }
                }
                let show = jump_visibility(this.show_jump_button, distance) && !this.pinned;
                if show != this.show_jump_button {
                    this.show_jump_button = show;
                }
                cx.notify();
            })
            .ok();
        });
    }

    fn on_scroll_wheel(
        &mut self,
        event: &ScrollWheelEvent,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        let toward_top = matches!(event.delta, ScrollDelta::Lines(delta) if delta.y > 0.0);
        self.input_escaped = std::mem::take(&mut self.list_took_input)
            && toward_top
            && self.list.max_offset_for_scrollbar().y > px(0.0);
        if self.input_escaped {
            self.pinned = false;
            self.spring.reset();
            self.spring_last_tick = None;
        }
    }

    fn on_selection_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !event.dragging() || !crate::markdown::selection::is_dragging() {
            self.stop_selection_scroll();
            return;
        }
        self.selection_drag_position = Some(event.position);
        if render::update_drag_at(event.position) {
            cx.notify();
        }
        self.schedule_selection_scroll(cx);
    }

    fn on_selection_mouse_down(
        &mut self,
        event: &gpui::MouseDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !crate::markdown::selection::is_dragging() {
            return;
        }
        self.selection_drag_position = Some(event.position);
        self.discard_pending_viewport();
        self.user_collapse_scroll = None;
        self.stop_automatic_scrolling();
        self.materialize_scroll_anchor();
        cx.notify();
    }

    fn on_selection_mouse_up(
        &mut self,
        _event: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let was_selecting = self.selection_drag_position.is_some();
        self.stop_selection_scroll();
        if let Some(_text) = crate::markdown::selection::end_active_drag() {
            #[cfg(any(target_os = "linux", target_os = "freebsd"))]
            cx.write_to_primary(ClipboardItem::new_string(_text));
        }
        if was_selecting {
            self.last_scroll_distance = self.distance_from_bottom();
            self.show_jump_button =
                jump_visibility(self.show_jump_button, self.last_scroll_distance);
            cx.notify();
        }
    }

    fn stop_selection_scroll(&mut self) {
        self.selection_drag_position = None;
        self.selection_scroll_task = None;
    }

    fn schedule_selection_scroll(&mut self, cx: &mut Context<Self>) {
        if self.selection_scroll_task.is_some() || !crate::markdown::selection::is_dragging() {
            return;
        }
        let Some(position) = self.selection_drag_position else {
            return;
        };
        if selection_scroll_step(self.list.viewport_bounds(), position) == 0.0 {
            return;
        }
        self.selection_scroll_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(SELECTION_SCROLL_TICK_MS))
                .await;
            let _ = this.update(cx, |transcript, cx| {
                transcript.selection_scroll_task = None;
                transcript.step_selection_scroll(cx);
            });
        }));
    }

    fn step_selection_scroll(&mut self, cx: &mut Context<Self>) {
        if !crate::markdown::selection::is_dragging() {
            self.stop_selection_scroll();
            return;
        }
        let Some(position) = self.selection_drag_position else {
            return;
        };
        let step = selection_scroll_step(self.list.viewport_bounds(), position);
        if step == 0.0 {
            return;
        }

        render::update_drag_at(position);
        self.begin_scroll_navigation();
        self.list.scroll_by(px(step));
        self.last_scroll_distance = self.distance_from_bottom();
        self.show_jump_button = jump_visibility(self.show_jump_button, self.last_scroll_distance);
        cx.notify();
        self.schedule_selection_scroll(cx);
    }

    pub fn on_own_send(&mut self, chat_id: String, message_id: String, cx: &mut Context<Self>) {
        self.user_collapse_scroll = None;
        self.cancel_user_hold();
        self.discard_pending_viewport();
        self.pinned = false;
        self.show_jump_button = false;
        self.spring.reset();
        self.spring_last_tick = None;
        self.spring_settled_at = None;
        self.spring_kick = false;
        self.scroll_anim = None;

        self.materialize_scroll_anchor();
        let prompt_ix = self
            .rows
            .iter()
            .position(|row| row.turn_start && row.entry_id == message_id.as_str());
        self.own_turn = Some(OwnTurnAnchor {
            chat_id,
            message_id: SharedString::from(message_id),
            held: true,
            positioned: false,
            seen_prompt: prompt_ix.is_some(),
        });
        self.own_turn_last_tick = None;
        self.own_turn_kick = true;
        self.remeasure_last_row();
        cx.notify();
    }

    pub fn on_own_queued_send(
        &mut self,
        chat_id: String,
        message_id: String,
        cx: &mut Context<Self>,
    ) {
        let materialized = self.chat_id.as_deref() == Some(chat_id.as_str())
            && self
                .rows
                .iter()
                .any(|row| row.turn_start && row.entry_id == message_id.as_str());
        if materialized {
            self.on_own_send(chat_id, message_id, cx);
        } else {
            self.pending_queued_turns.register(chat_id, message_id);
        }
    }

    fn promote_materialized_queued_turn(&mut self, attached: bool, cx: &mut Context<Self>) {
        let Some(chat_id) = self.chat_id.clone() else {
            return;
        };
        let Some(message_id) = self
            .pending_queued_turns
            .take_latest_materialized(&chat_id, &self.rows)
        else {
            return;
        };
        if !attached {
            self.on_own_send(chat_id, message_id, cx);
        }
    }

    fn materialize_scroll_anchor(&mut self) {
        if !self.is_glued() {
            return;
        }
        let vp_top = f32::from(self.list.viewport_bounds().top());
        for ix in 0..self.rows.len() {
            if let Some(bounds) = self.list.bounds_for_item(ix)
                && f32::from(bounds.bottom()) > vp_top + 0.5
            {
                self.list.scroll_to(ListOffset {
                    item_ix: ix,
                    offset_in_item: px(vp_top - f32::from(bounds.top())),
                });
                return;
            }
        }

        if !self.rows.is_empty() {
            let viewport_height = f32::from(self.list.viewport_bounds().size.height);
            self.list.scroll_by(px(-1.0));
            let content_height = -f32::from(self.list.scroll_px_offset_for_scrollbar().y) + 1.0;
            if content_height < viewport_height {
                self.list.scroll_to(ListOffset {
                    item_ix: 0,
                    offset_in_item: px(content_height - viewport_height),
                });
            } else {
                self.list.scroll_by(px(1.0 - viewport_height));
            }
        }
    }

    pub(crate) fn own_send_inset(anchor_ix: usize) -> f32 {
        if anchor_ix == 0 {
            0.0
        } else {
            OWN_SEND_TOP_INSET_PX
        }
    }

    fn own_turn_anchor_ix(&self) -> Option<usize> {
        let anchor = self.own_turn.as_ref()?;
        self.rows
            .iter()
            .position(|row| row.turn_start && row.entry_id == anchor.message_id)
    }

    fn reconcile_own_turn_prompt(&mut self) {
        let Some(message_id) = self
            .own_turn
            .as_ref()
            .map(|anchor| anchor.message_id.clone())
        else {
            return;
        };
        let exists = self
            .rows
            .iter()
            .any(|row| row.turn_start && row.entry_id == message_id);
        let keep = self
            .own_turn
            .as_mut()
            .is_some_and(|anchor| anchor.observe_prompt(exists));
        if keep {
            return;
        }

        self.own_turn = None;
        self.own_turn_kick = false;
        self.own_turn_last_tick = None;
        self.remeasure_last_row();
        self.last_scroll_distance = self.distance_from_bottom();
        self.show_jump_button = jump_visibility(self.show_jump_button, self.last_scroll_distance);
        self.viewport_finalize_pending = true;
    }

    fn update_runway_minimum(&mut self, cx: &gpui::App) {
        if let Some(ix) = self.own_turn_anchor_ix() {
            let expansion = self.user_folds.get(&self.rows[ix].id).map_or(0.0, |fold| {
                let target = if fold.open == Some(true) {
                    fold.user_expansion_height
                } else {
                    0.0
                };
                match fold.toggled_at {
                    Some(at) if !motion::reduced_motion(cx) && fold.duration_ms > 0 => {
                        let raw = (at.elapsed().as_secs_f32() * 1000.0 / fold.duration_ms as f32)
                            .clamp(0.0, 1.0);
                        let progress = user_resize_spec(fold.user_expansion_height).progress(raw);
                        motion::lerp(fold.user_expansion_height - target, target, progress)
                    }
                    _ => target,
                }
            });
            self.list.set_tail_reservation(Some((
                ix,
                px(Self::own_send_inset(ix) - OWN_SEND_SCROLL_SLACK_PX - expansion),
            )));
        } else if self.own_turn.is_none() {
            self.list.set_tail_reservation(None);
        }
    }

    fn scroll_own_turn_by(&self, delta: f32) {
        let offset = self.list.logical_scroll_top();
        if offset.item_ix == 0 && offset.offset_in_item < px(0.0) {
            self.list.scroll_to(ListOffset {
                item_ix: 0,
                offset_in_item: offset.offset_in_item + px(delta),
            });
        } else {
            self.list.scroll_by(px(delta));
        }
    }

    fn step_own_turn(&mut self, cx: &mut Context<Self>) {
        if self.route_exit_pending(cx) {
            return;
        }
        self.own_turn_kick = false;

        self.last_scroll_distance = self.distance_from_bottom();
        let Some(anchor_ix) = self.own_turn_anchor_ix() else {
            return;
        };
        if let Some(anchor) = self.own_turn.as_mut() {
            anchor.seen_prompt = true;
        }
        let viewport = self.list.viewport_bounds();
        let viewport_height = f32::from(viewport.size.height);
        if viewport_height <= 0.0 {
            self.own_turn_kick = true;
            cx.notify();
            return;
        }
        let inset = Self::own_send_inset(anchor_ix);
        if self.is_glued() && self.own_turn.as_ref().is_some_and(|anchor| anchor.held) {
            self.list.scroll_by(px(-viewport_height));
        }
        let anchor_bounds = self.list.bounds_for_item(anchor_ix);

        if self.list.tail_reservation_filled() {
            let held = self.own_turn.take().is_some_and(|a| a.held);
            self.own_turn_last_tick = None;
            self.list.set_tail_reservation(None);
            if held
                || self.pinned
                || (self.selection_drag_position.is_none()
                    && self.distance_from_bottom() <= AT_BOTTOM_PX)
            {
                self.engage_pin(cx);
            } else {
                cx.notify();
            }
            return;
        }

        let (held, positioned) = self
            .own_turn
            .as_ref()
            .map_or((false, false), |a| (a.held, a.positioned));
        if !held {
            return;
        }
        if positioned {
            let moved = match anchor_bounds {
                Some(b) => {
                    let err = f32::from(b.top()) - (f32::from(viewport.top()) + inset);

                    err > 0.5 || err < -(OWN_SEND_SCROLL_SLACK_PX + 2.0)
                }

                None => self.distance_from_bottom() > OWN_SEND_SCROLL_SLACK_PX + 8.0,
            };
            if moved {
                match anchor_bounds {
                    Some(b) => {
                        let err = f32::from(b.top()) - (f32::from(viewport.top()) + inset);
                        let now = Instant::now();
                        let frames = match self.own_turn_last_tick {
                            Some(last) => (now.duration_since(last).as_secs_f32() * 1000.0
                                / SPRING_FRAME_MS)
                                .min(SPRING_MAX_CATCHUP_FRAMES),
                            None => 1.0,
                        };
                        self.own_turn_last_tick = Some(now);
                        let ease = 1.0 - OWN_SEND_GLIDE_RETAIN.powf(frames);
                        if err.abs() <= OWN_SEND_GLIDE_SNAP_PX {
                            self.list.scroll_by(px(err));
                            self.own_turn_last_tick = None;
                        } else {
                            self.scroll_own_turn_by(err * ease);
                        }
                        self.own_turn_kick = true;
                    }
                    None => {
                        self.list.scroll_to(ListOffset {
                            item_ix: anchor_ix,
                            offset_in_item: px(-inset),
                        });
                        self.own_turn_last_tick = None;
                    }
                }
                cx.notify();
            } else {
                self.own_turn_last_tick = None;
            }
            return;
        }
        let now = Instant::now();
        let frames = match self.own_turn_last_tick {
            Some(last) => (now.duration_since(last).as_secs_f32() * 1000.0 / SPRING_FRAME_MS)
                .min(SPRING_MAX_CATCHUP_FRAMES),
            None => 1.0,
        };
        self.own_turn_last_tick = Some(now);
        let ease = 1.0 - OWN_SEND_GLIDE_RETAIN.powf(frames);

        let (err, anchored) = match anchor_bounds {
            Some(bounds) => (
                f32::from(bounds.top()) - (f32::from(viewport.top()) + inset),
                true,
            ),
            None if self.list.logical_scroll_top().item_ix == anchor_ix => (
                -f32::from(self.list.logical_scroll_top().offset_in_item) - inset,
                true,
            ),
            None => {
                let current = f32::from(self.list.scroll_px_offset_for_scrollbar().y);
                let target = -f32::from(self.list.offset_for_item(anchor_ix)) + inset;
                (current - target, false)
            }
        };
        let glide_max = GLIDE_MAX_VIEWPORTS * viewport_height;
        let err = if err > glide_max {
            self.list.scroll_by(px(err - glide_max));
            glide_max
        } else {
            err
        };
        let land = |list: &ListState| {
            list.scroll_to(ListOffset {
                item_ix: anchor_ix,
                offset_in_item: px(-inset),
            });
        };
        if motion::reduced_motion(cx) {
            land(&self.list);
            if let Some(anchor) = self.own_turn.as_mut() {
                anchor.positioned = true;
            }
            self.own_turn_last_tick = None;
        } else if anchored
            && err <= OWN_SEND_GLIDE_SNAP_PX
            && err >= -(OWN_SEND_SCROLL_SLACK_PX + 2.0)
        {
            if err > 0.5 {
                land(&self.list);
            }
            if let Some(anchor) = self.own_turn.as_mut() {
                anchor.positioned = true;
            }
            self.own_turn_last_tick = None;
        } else if !anchored && err <= OWN_SEND_GLIDE_SNAP_PX {
            land(&self.list);
            if let Some(anchor) = self.own_turn.as_mut() {
                anchor.positioned = true;
            }
            self.own_turn_last_tick = None;
        } else {
            self.scroll_own_turn_by(err * ease);
            if own_turn_glide_crossed(self.list.logical_scroll_top(), anchor_ix, inset) {
                land(&self.list);
            }
        }
        self.own_turn_kick = true;
        cx.notify();
    }

    pub fn is_pinned(&self) -> bool {
        self.pinned
    }

    pub fn jump_button_shown(&self) -> bool {
        self.show_jump_button
    }

    pub fn jump_to_bottom(&mut self, cx: &mut Context<Self>) {
        self.user_collapse_scroll = None;
        self.cancel_user_hold();
        self.discard_pending_viewport();

        if self.own_turn_anchor_ix().is_some_and(|ix| {
            self.user_folds
                .get(&self.rows[ix].id)
                .is_some_and(|fold| fold.open == Some(true))
        }) {
            self.release_own_turn_hold();
            self.engage_pin(cx);
            return;
        }

        if let Some(anchor) = self.own_turn.as_mut() {
            anchor.held = true;
            anchor.positioned = false;
            self.own_turn_last_tick = None;
            self.own_turn_kick = true;
            self.show_jump_button = false;
            cx.notify();
            return;
        }
        self.engage_pin(cx);
    }

    fn engage_pin(&mut self, cx: &mut Context<Self>) {
        self.pinned = true;
        self.show_jump_button = false;
        if motion::reduced_motion(cx) {
            self.list.scroll_to_end();
            cx.notify();
            return;
        }
        let viewport = f32::from(self.list.viewport_bounds().size.height);
        let distance = self.distance_from_bottom();
        let glide_max = GLIDE_MAX_VIEWPORTS * viewport;
        if viewport > 0.0 && distance > glide_max {
            self.list.scroll_by(px(distance - glide_max));
        }
        self.wake_spring();
        cx.notify();
    }

    fn wake_spring(&mut self) {
        if self.spring_settled_at.is_some_and(|settled| {
            settled.elapsed() >= Duration::from_millis(SPRING_SETTLE_GRACE_MS)
        }) {
            self.spring.reset();
            self.spring_last_tick = None;
        }
        self.spring_settled_at = None;
        self.spring_kick = true;
    }

    fn spring_should_run(&self) -> bool {
        self.spring_kick || StickSpring::needs_frame(self.distance_from_bottom())
    }

    pub(crate) fn is_glued(&self) -> bool {
        self.list.logical_scroll_top().item_ix >= self.rows.len()
    }

    fn step_spring(&mut self, cx: &mut Context<Self>) {
        if self.route_exit_pending(cx) {
            return;
        }
        self.spring_kick = false;
        if !self.pinned {
            self.spring_last_tick = None;
            return;
        }
        let now = Instant::now();
        if self.spring_settled_at.is_some_and(|settled| {
            now.duration_since(settled) >= Duration::from_millis(SPRING_SETTLE_GRACE_MS)
        }) {
            self.spring.reset();
            self.spring_last_tick = None;
            self.spring_settled_at = None;
        }
        let frames = match self.spring_last_tick {
            Some(last) => (now.duration_since(last).as_secs_f32() * 1000.0 / SPRING_FRAME_MS)
                .min(SPRING_MAX_CATCHUP_FRAMES),
            None => 1.0,
        };
        self.spring_last_tick = Some(now);

        let target = f32::from(self.list.max_offset_for_scrollbar().y);
        let mut distance = self.distance_from_bottom();

        let viewport = f32::from(self.list.viewport_bounds().size.height);
        let glide_max = GLIDE_MAX_VIEWPORTS * viewport;
        if viewport > 0.0 && distance > glide_max {
            self.list.scroll_by(px(distance - glide_max));
            distance = glide_max;
        }
        let pos = target - distance;
        let next = self.spring.step(pos, target, frames);
        if next > pos {
            self.list.scroll_by(px(next - pos));
        }
        self.last_scroll_distance = (target - next).max(0.0);

        if target - next <= 0.5 {
            self.list.scroll_to_end();
            self.spring_settled_at.get_or_insert(now);
        } else {
            self.spring_settled_at = None;
        }

        if next > pos || StickSpring::needs_frame(self.last_scroll_distance) {
            cx.notify();
        }
    }

    pub(crate) fn retain_for_route_exit(&mut self) {
        self.retain_on_deselect = true;
    }

    fn route_exit_pending(&self, cx: &gpui::App) -> bool {
        self.retain_on_deselect
            && self.doc_override.is_none()
            && self.state.read(cx).selected_chat.is_none()
            && self.chat_id.is_some()
    }

    pub(crate) fn finish_route_exit(&mut self, cx: &mut Context<Self>) {
        if self.state.read(cx).selected_chat.is_none() && self.chat_id.is_some() {
            self.retain_on_deselect = false;
            self.sync(cx);
            self.retain_on_deselect = true;
        }
    }

    fn sync(&mut self, cx: &mut Context<Self>) {
        if self.retain_on_deselect
            && self.doc_override.is_none()
            && self.state.read(cx).selected_chat.is_none()
            && self.chat_id.is_some()
        {
            self.veil_attach_pending = true;
            return;
        }
        let (selected, replay) = {
            let s = self.state.read(cx);
            match &self.doc_override {
                Some(doc_id) => (Some(doc_id.clone()), TranscriptReplayState::Populated),
                None => {
                    let replay = if !s.transcript_replayed {
                        TranscriptReplayState::Pending
                    } else if s.transcript.is_empty() {
                        TranscriptReplayState::Empty
                    } else {
                        TranscriptReplayState::Populated
                    };
                    (s.selected_chat.clone(), replay)
                }
            }
        };

        let source = (
            selected.clone(),
            replay,
            self.state.read(cx).transcript_revision,
        );
        if self.last_source.as_ref() == Some(&source) {
            return;
        }
        self.last_source = Some(source);

        let attached = selected != self.chat_id;

        if attached || replay == TranscriptReplayState::Pending {
            self.veil_baseline.clear();
            self.veil_attach_pending = true;
        }
        if attached {
            let saved_viewport = selected
                .as_ref()
                .and_then(|chat_id| self.saved_viewports.get_cloned_and_touch(chat_id));
            self.remember_current_viewport();
            let keep_own_turn = self
                .own_turn
                .as_ref()
                .is_some_and(|anchor| selected.as_deref() == Some(anchor.chat_id.as_str()));
            if !keep_own_turn {
                self.own_turn = None;
                self.own_turn_kick = false;
                self.own_turn_last_tick = None;
            }
            self.chat_id = selected;
            self.rows.clear();
            self.rows_revision = self.rows_revision.wrapping_add(1);
            self.tool_images.clear(cx);
            self.row_cache.clear();
            self.live_parsers.clear();
            self.tree_cache.clear();
            self.folds.clear();
            self.tool_group_reveals.clear();
            self.last_replay_baseline = None;
            self.historical_markdown.clear();
            self.user_folds.clear();
            self.user_heights.clear();
            self.compact_fold_heights.clear();
            self.compact_fold_settle = None;
            self.user_hold_token = self.user_hold_token.wrapping_add(1);
            self.user_hold_task = None;
            self.user_collapse_scroll = None;
            self.veils.clear();
            self.render_cache.borrow_mut().clear();
            self.highlights.entries.clear();
            self.copied_message = None;
            self.copied_message_clear = None;
            self.list.reset(0);
            self.pending_viewport = None;
            self.viewport_generation = self.viewport_generation.wrapping_add(1);
            self.viewport_finalize_pending = false;
            if self.own_turn.is_some() {
                self.pinned = false;
                self.last_scroll_distance = 0.0;
                self.show_jump_button = false;
            } else if let Some(SavedViewport::Anchored {
                anchor,
                distance_from_bottom,
                own_turn,
            }) = saved_viewport
            {
                self.pinned = false;
                self.last_scroll_distance = distance_from_bottom;
                self.show_jump_button = distance_from_bottom > SCROLL_BUTTON_THRESHOLD_PX;
                self.pending_viewport = Some(SavedViewport::Anchored {
                    anchor,
                    distance_from_bottom,
                    own_turn,
                });
            } else {
                self.pinned = true;
                self.last_scroll_distance = 0.0;
                self.show_jump_button = false;
            }
            self.spring.reset();
            self.spring_last_tick = None;
            self.spring_settled_at = None;
            self.spring_kick = false;
            self.scroll_anim = None;
            self.stop_selection_scroll();
        }

        let mut new_rows: Vec<Row> = Vec::new();

        let (entries_empty, tail_streaming) = {
            let state = self.state.clone();
            let state = state.read(cx);
            let entries = match &self.doc_override {
                Some(doc_id) => state.sub_transcript(doc_id),
                None => state.transcript.as_slice(),
            };
            let prepared = self
                .chat_id
                .as_ref()
                .and_then(|id| state.prepared_transcripts.get(id));
            for entry in entries {
                if !self.compact_mode
                    && let Some(rows) = prepared.and_then(|p| p.rows.get(&entry.id))
                {
                    new_rows.extend(rows.iter().cloned());
                } else {
                    new_rows.extend(self.rows_for(entry, false));
                }
            }
            if self.doc_override.is_none() {
                for echo in state.pending_echoes() {
                    new_rows.extend(self.rows_for(echo, true));
                }
            }
            (
                entries.is_empty(),
                entries
                    .last()
                    .is_some_and(|e| e.status == Some(MessageStatus::Streaming)),
            )
        };

        let baseline = self
            .chat_id
            .as_deref()
            .and_then(|id| self.state.read(cx).transcript_baseline(id))
            .cloned();
        let baseline_changed = baseline.as_ref().is_some_and(|baseline| {
            self.last_replay_baseline
                .as_ref()
                .is_none_or(|previous| !Arc::ptr_eq(previous, baseline))
        });
        let mut historical_tools: HashMap<SharedString, HashSet<String>> = HashMap::new();
        let mut fully_historical: HashSet<SharedString> = HashSet::new();
        if baseline_changed {
            let baseline = baseline.as_ref().unwrap();
            let state = self.state.read(cx);
            let entries = match &self.doc_override {
                Some(id) => state.sub_transcript(id),
                None => &state.transcript,
            };
            let previous_markdown = std::mem::take(&mut self.historical_markdown);
            let prepared = self
                .chat_id
                .as_ref()
                .and_then(|id| state.prepared_transcripts.get(id));
            let mut historical_rows = Vec::new();
            for entry in entries {
                let covered = prepared.map_or_else(
                    || baseline.covers(entry),
                    |p| {
                        Arc::ptr_eq(baseline, &p.navigation_baseline)
                            || p.fully_historical.contains(&entry.id)
                    },
                );
                if covered {
                    fully_historical.insert(entry.id.clone().into());
                    continue;
                }
                if !self.compact_mode
                    && let Some(rows) = self
                        .chat_id
                        .as_ref()
                        .and_then(|id| state.prepared_transcripts.get(id))
                        .and_then(|p| p.historical.get(&entry.id))
                {
                    historical_rows.extend(rows.iter().cloned());
                    continue;
                }
                let Some(historical) = baseline.historical_entry(entry) else {
                    continue;
                };
                historical_rows.extend(rows_for_entry(
                    &historical,
                    false,
                    self.compact_mode,
                    &mut |_, text| Arc::new(parse_full(text)),
                ));
            }

            historical_rows.extend(
                new_rows
                    .iter()
                    .filter(|row| {
                        fully_historical.contains(&row.entry_id)
                            && matches!(row.kind, RowKind::LiveMarkdown { .. })
                    })
                    .cloned(),
            );
            for row in historical_rows {
                match &row.kind {
                    RowKind::ToolGroup { tools, .. }
                        if !fully_historical.contains(&row.entry_id) =>
                    {
                        historical_tools
                            .entry(row.entry_id.clone())
                            .or_default()
                            .extend(tools.iter().map(|tool| tool.part_id.clone()));
                    }
                    RowKind::LiveMarkdown { .. } => {
                        if previous_markdown
                            .get(&row.id)
                            .is_none_or(|old| old.version != row.version)
                        {
                            self.veils.remove(&row.id);
                        }
                        self.historical_markdown.insert(row.id.clone(), row);
                    }
                    _ => {}
                }
            }
            self.last_replay_baseline = Some(baseline.clone());
        }

        let replay_baseline = self.veil_attach_pending && !entries_empty;
        if replay_baseline {
            self.tool_group_reveals.clear();
            for fold in self.folds.values_mut() {
                fold.toggled_at = None;
                fold.disclosure_at = None;
            }
        }
        let previous_tools: HashMap<SharedString, HashMap<String, Option<Instant>>> = self
            .rows
            .iter()
            .filter(|row| !fully_historical.contains(&row.entry_id))
            .filter_map(|row| match &row.kind {
                RowKind::ToolGroup { tools, .. } => {
                    let reveal = self.tool_group_reveals.get(&row.id);
                    Some((
                        row.id.clone(),
                        tools
                            .iter()
                            .enumerate()
                            .map(|(ix, tool)| {
                                (
                                    tool.part_id.clone(),
                                    reveal.and_then(|r| r.starts.get(ix).copied().flatten()),
                                )
                            })
                            .collect(),
                    ))
                }
                _ => None,
            })
            .collect();
        let now = Instant::now();
        let mut live_tool_groups = HashSet::new();
        for row in &new_rows {
            let RowKind::ToolGroup { tools, .. } = &row.kind else {
                continue;
            };

            if !self.compact_mode && !tool_group_collapses(tools) {
                continue;
            }
            live_tool_groups.insert(row.id.clone());
            let historical = historical_tools.get(&row.entry_id);
            let whole_group_historical =
                fully_historical.contains(&row.entry_id) || (replay_baseline && baseline.is_none());
            let is_historical = |tool: &ToolItem| {
                whole_group_historical || historical.is_some_and(|ids| ids.contains(&tool.part_id))
            };
            let historical_count = if whole_group_historical {
                tools.len()
            } else {
                tools.iter().filter(|tool| is_historical(tool)).count()
            };
            let previous = previous_tools.get(&row.id);
            let is_new_group = historical_count == 0 && previous.is_none();
            let reveal = self.tool_group_reveals.entry(row.id.clone()).or_default();
            if baseline_changed && historical_count > 0 {
                reveal.rendered_open = None;
                if let Some(fold) = self.folds.get_mut(&row.id) {
                    fold.toggled_at = None;
                    fold.disclosure_at = None;
                }
            }
            reveal.shimmer_started_at.get_or_insert(now);
            if is_new_group {
                reveal.header_started_at.get_or_insert(now);
            }
            if baseline_changed && historical_count == tools.len() {
                reveal.header_started_at = None;
            }
            let first_row_delay = is_new_group.then_some(TOOL_FIRST_ROW_DELAY_MS).unwrap_or(0);
            let mut arrival_ix = 0;
            if whole_group_historical {
                reveal.starts.clear();
                reveal.starts.resize(tools.len(), None);
                continue;
            }
            reveal.starts = tools
                .iter()
                .map(|tool| {
                    if is_historical(tool) {
                        return None;
                    }
                    if let Some(start) = previous.and_then(|tools| tools.get(&tool.part_id)) {
                        return *start;
                    }
                    let start = now
                        + Duration::from_millis(first_row_delay + arrival_ix * TOOL_ROW_STAGGER_MS);
                    arrival_ix += 1;
                    Some(start)
                })
                .collect();
        }
        self.tool_group_reveals
            .retain(|row_id, _| live_tool_groups.contains(row_id));

        let active_code_fences: HashSet<SharedString> = new_rows
            .iter()
            .flat_map(|row| match &row.kind {
                RowKind::Markdown { tree, block_ix } | RowKind::LiveMarkdown { tree, block_ix } => {
                    tree.blocks
                        .get(*block_ix)
                        .map(|top| {
                            render::code_block_indices(&top.block, *block_ix)
                                .into_iter()
                                .map(|ix| format!("{}#code{ix}", row.id).into())
                                .collect()
                        })
                        .unwrap_or_default()
                }
                _ => Vec::new(),
            })
            .collect();
        self.code_fences
            .retain(|key, _| active_code_fences.contains(key));

        if self.diagrams.borrow().has_source_toggles() {
            let row_ids: HashSet<&str> = new_rows.iter().map(|row| row.id.as_ref()).collect();
            self.diagrams.borrow_mut().retain_rows(&row_ids);
        }

        if self.veil_attach_pending
            && (!entries_empty || replay.authoritative_empty() || baseline_changed)
        {
            self.veil_attach_pending = false;
            self.veil_baseline = new_rows
                .iter()
                .filter(|r| baseline.is_none() && matches!(r.kind, RowKind::LiveMarkdown { .. }))
                .map(|r| r.id.clone())
                .collect();
        }

        let active_markdown: HashSet<&SharedString> = new_rows
            .iter()
            .filter(|row| matches!(row.kind, RowKind::LiveMarkdown { .. }))
            .map(|row| &row.id)
            .collect();
        self.veils.retain(|id, _| active_markdown.contains(id));
        self.veil_baseline.retain(|id| active_markdown.contains(id));
        self.historical_markdown
            .retain(|id, _| active_markdown.contains(id));

        let live_following =
            should_anchor_live_stream(self.pinned, self.distance_from_bottom(), tail_streaming);
        let was_empty = self.rows.is_empty();
        let old_last = self.rows.len().checked_sub(1);
        match diff_rows(&self.rows, &new_rows) {
            None => {
                self.rows = new_rows;
                self.rows_revision = self.rows_revision.wrapping_add(1);
                self.refresh_protected_attachments(cx);
                self.release_departed_tool_images(cx);
                self.reconcile_own_turn_prompt();

                if self.restore_pending_viewport(replay) {
                    cx.notify();
                }
                self.promote_materialized_queued_turn(attached, cx);
                return;
            }
            Some((old_range, count)) => {
                for row in &self.rows[old_range.clone()] {
                    let mut cache = self.render_cache.borrow_mut();
                    cache.invalidate_row(&row.id);
                    if matches!(row.kind, RowKind::User { .. }) {
                        cache.invalidate_row(&user_markdown_key(&row.id));
                    }
                }
                let after = old_range.start + count;
                if old_range.len() == count {
                    self.list.remeasure_items(old_range);
                } else {
                    self.list.splice(old_range, count);
                }

                if after < new_rows.len() {
                    self.list.remeasure_items(after..after + 1);
                }
                self.viewport_layout_revision = self.viewport_layout_revision.wrapping_add(1);
            }
        }
        self.rows = new_rows;
        self.rows_revision = self.rows_revision.wrapping_add(1);
        if old_last != self.rows.len().checked_sub(1) {
            if let Some(ix) = old_last.filter(|&ix| ix < self.rows.len()) {
                self.list.remeasure_items(ix..ix + 1);
            }
            if was_empty && self.own_turn.is_some() && !self.rows.is_empty() {
                self.list.scroll_to(ListOffset {
                    item_ix: 0,
                    offset_in_item: -self.list.viewport_bounds().size.height,
                });
            }
        }
        self.refresh_protected_attachments(cx);
        self.release_departed_tool_images(cx);
        self.reconcile_own_turn_prompt();
        self.restore_pending_viewport(replay);
        self.promote_materialized_queued_turn(attached, cx);
        if self.land_end_pending && !self.rows.is_empty() {
            self.land_end_pending = false;
            self.list.scroll_to_end();
        }
        if self.own_turn.is_some() {
            self.own_turn_kick = true;
        }
        if self.pinned {
            if live_following || baseline_changed {
                self.list.scroll_to_end();
                self.spring.reset();
                self.spring_last_tick = None;
                self.spring_settled_at = None;
                self.spring_kick = false;
                self.last_scroll_distance = 0.0;
            } else {
                if motion::reduced_motion(cx) || was_empty {
                    self.list.scroll_to_end();
                } else if self.is_glued() {
                    self.list.scroll_by(px(-0.75));
                }
                self.spring_kick = true;
            }
        }
        cx.notify();
    }

    fn compact_worked_secs_for(&self, entry: &SessionMessageEntry) -> Option<i64> {
        if !self.compact_mode || entry.role != MessageRole::Assistant {
            return None;
        }
        if entry.status == Some(MessageStatus::Streaming) {
            return None;
        }
        if let Some(ms) = entry.duration_ms {
            return (ms > 0).then_some((ms / 1000).max(1));
        }
        self.compact_last_elapsed
            .get(&entry.id)
            .copied()
            .filter(|&secs| secs > 0)
    }

    fn rows_for(&mut self, entry: &SessionMessageEntry, pending: bool) -> Vec<Row> {
        let streaming = entry.status == Some(MessageStatus::Streaming);

        let fingerprint = if streaming {
            0
        } else {
            entry_fingerprint(entry, pending) ^ ((self.compact_mode as u64) << 63)
        };
        let mut rows = if !streaming
            && let Some(cached) = self.row_cache.get(&entry.id)
            && cached.fingerprint == fingerprint
        {
            cached.rows.clone()
        } else {
            let live_parsers = &mut self.live_parsers;
            let tree_cache = &mut self.tree_cache;
            let mut parse = |key: &str, text: &str| -> Arc<BlockTree> {
                parse_for_row(streaming, key, text, live_parsers, tree_cache).0
            };
            rows_for_entry(entry, pending, self.compact_mode, &mut parse)
        };
        if let Some(secs) = self.compact_worked_secs_for(entry) {
            for row in &mut rows {
                if let RowKind::ToolGroup {
                    worked_secs,
                    compact_shell: true,
                    ..
                } = &mut row.kind
                {
                    *worked_secs = Some(secs);
                }
            }
        }

        if !streaming {
            self.row_cache.insert(
                entry.id.clone(),
                CachedRows {
                    fingerprint,
                    rows: rows.clone(),
                },
            );
        }
        rows.retain(|row| match &row.compact_fold {
            None => true,

            Some(id) => self.folds.get(id).is_some_and(|fold| {
                fold.open == Some(true)
                    || fold
                        .toggled_at
                        .is_some_and(|at| at.elapsed() < FOLD_TWEEN_WINDOW)
            }),
        });
        rows
    }

    fn toggle_user_fold(
        &mut self,
        row_id: SharedString,
        row_ix: usize,
        collapsed_h: f32,
        full_h: f32,
        reduced_motion: bool,
    ) {
        let duration_ms = user_resize_duration_ms(full_h - collapsed_h);

        self.begin_scroll_navigation();
        let entry = self.user_folds.entry(row_id).or_default();
        let currently_open = entry.open.unwrap_or(false);
        entry.from = if currently_open { full_h } else { collapsed_h };
        entry.open = Some(!currently_open);
        entry.epoch += 1;
        entry.toggled_at = Some(Instant::now());
        entry.duration_ms = duration_ms;
        entry.user_expansion_height = (full_h - collapsed_h).max(0.0);

        let Some(item_bounds) = self.list.bounds_for_item(row_ix) else {
            return;
        };
        let viewport = self.list.viewport_bounds();
        let initial_top = f32::from(item_bounds.top());

        let viewport_top = f32::from(viewport.top()) + Theme::TRANSCRIPT_FADE_BAND + 28.0;
        let target_height = if currently_open { collapsed_h } else { full_h };
        let viewport_bottom = f32::from(viewport.bottom()) - target_height - 12.0;
        let target_top = if viewport_bottom >= viewport_top {
            initial_top.clamp(viewport_top, viewport_bottom)
        } else {
            viewport_top
        };
        let needs_scroll = (target_top - initial_top).abs() > 0.5;

        if needs_scroll {
            if reduced_motion {
                if let Some(current) = self.list.bounds_for_item(row_ix) {
                    self.list
                        .scroll_by(px(f32::from(current.top()) - target_top));
                }
            } else {
                self.user_collapse_scroll = Some(UserCollapseScroll {
                    started_at: Instant::now(),
                    duration_ms,
                    height_delta: (full_h - collapsed_h).max(0.0),
                    row_ix,
                    initial_top,
                    target_top,
                });
            }
        }
    }

    fn cancel_user_hold(&mut self) {
        self.user_hold_token = self.user_hold_token.wrapping_add(1);
        self.user_hold_task = None;
    }

    fn arm_user_hold(
        &mut self,
        row_id: SharedString,
        row_ix: usize,
        collapsed_h: f32,
        measured_h: Rc<Cell<f32>>,
        selection_key: Arc<str>,
        cx: &mut Context<Self>,
    ) {
        const USER_HOLD_DELAY: Duration = Duration::from_millis(360);
        self.cancel_user_hold();
        self.user_hold_token = self.user_hold_token.wrapping_add(1);
        let token = self.user_hold_token;
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(USER_HOLD_DELAY).await;
            this.update(cx, |this, cx| {
                if this.user_hold_token != token {
                    return;
                }
                this.user_hold_task = None;
                crate::markdown::selection::clear_if_owner(&selection_key);
                this.toggle_user_fold(
                    row_id,
                    row_ix,
                    collapsed_h,
                    measured_h.get().max(collapsed_h),
                    motion::reduced_motion(cx),
                );
                cx.notify();
            })
            .ok();
        });
        self.user_hold_task = Some(task);
    }

    fn step_user_collapse_scroll(&mut self, cx: &mut Context<Self>) {
        let Some(scroll) = self.user_collapse_scroll.as_ref() else {
            return;
        };
        let started_at = scroll.started_at;
        let duration_ms = scroll.duration_ms;
        let height_delta = scroll.height_delta;
        let row_ix = scroll.row_ix;
        let initial_top = scroll.initial_top;
        let target_top = scroll.target_top;
        let raw =
            (started_at.elapsed().as_secs_f32() / (duration_ms as f32 / 1000.0)).clamp(0.0, 1.0);
        let spec = user_resize_spec(height_delta);
        let progress = spec.progress(raw);
        let desired_top = motion::lerp(initial_top, target_top, progress);
        if let Some(current) = self.list.bounds_for_item(row_ix) {
            let correction = f32::from(current.top()) - desired_top;
            if correction.abs() > 0.1 {
                self.list.scroll_by(px(correction));
            }
        }
        if raw >= 1.0 {
            self.user_collapse_scroll = None;
            self.last_scroll_distance = self.distance_from_bottom();
            self.show_jump_button =
                jump_visibility(self.show_jump_button, self.last_scroll_distance);
        }
        cx.notify();
    }

    fn toggle_fold(
        &mut self,
        row_id: SharedString,
        open_height: f32,
        auto_open: bool,
        cx: &mut Context<Self>,
    ) {
        let shell_ix = self.rows.iter().position(|row| {
            row.id == row_id
                && matches!(
                    row.kind,
                    RowKind::ToolGroup {
                        compact_shell: true,
                        ..
                    }
                )
        });

        let body_height = shell_ix.map(|ix| {
            let total = self.compact_fold_total(&row_id, ix);
            let fold = self.folds.get(&row_id).copied().unwrap_or_default();
            compact_body_height(fold, total, motion::reduced_motion(cx), Instant::now())
        });
        let now_open = {
            let entry = self.folds.entry(row_id.clone()).or_default();
            let currently_open = entry.open.unwrap_or(auto_open);
            entry.from = body_height.unwrap_or(if currently_open { open_height } else { 0.0 });
            entry.open = Some(!currently_open);
            entry.epoch += 1;
            entry.toggled_at = Some(Instant::now());
            entry.disclosure_at = entry.toggled_at;
            !currently_open
        };
        if shell_ix.is_none() {
            return;
        }
        let reduce = motion::reduced_motion(cx);
        if now_open || reduce {
            if reduce && !now_open {
                if let Some(entry) = self.folds.get_mut(&row_id) {
                    entry.toggled_at = None;
                }
            }

            self.last_source = None;
            self.sync(cx);
        } else {
            self.compact_fold_settle = Some(cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(FOLD_TWEEN_WINDOW + Duration::from_millis(50))
                    .await;
                this.update(cx, |this, cx| {
                    this.last_source = None;
                    this.sync(cx);
                    cx.notify();
                })
                .ok();
            }));
        }
    }

    fn compact_fold_height(&self, row_id: &SharedString) -> f32 {
        self.compact_fold_heights
            .get(row_id)
            .map_or(0.0, |cell| cell.get())
    }

    fn compact_fold_total(&self, work_id: &SharedString, shell_ix: usize) -> f32 {
        self.rows
            .iter()
            .skip(shell_ix + 1)
            .take_while(|row| row.compact_fold.as_ref() == Some(work_id))
            .map(|row| self.compact_fold_height(&row.id))
            .sum()
    }

    fn refresh_protected_attachments(&self, cx: &Context<Self>) {
        if self.doc_override.is_some() {
            return;
        }
        crate::attachments::protect_attachments(self.protected_attachment_keys(cx));
    }

    fn protected_attachment_keys(&self, cx: &Context<Self>) -> HashSet<(String, String)> {
        let owners = self.attachment_owner_ids(cx);
        let mut keys = std::collections::HashSet::new();
        for row in &self.rows {
            if let RowKind::User {
                attachments,
                mentions,
                ..
            } = &row.kind
            {
                let chipped = mentions
                    .iter()
                    .filter(|span| span.kind == crate::composer::ChipKind::Image)
                    .filter_map(|span| span.upload.as_ref().map(|path| path.to_string()));
                for path in attachments
                    .iter()
                    .map(|att| att.path.clone())
                    .chain(chipped)
                {
                    for owner in &owners {
                        keys.insert((owner.clone(), path.clone()));
                    }
                }
            }
        }
        keys
    }

    fn attachment_owner_ids(&self, cx: &Context<Self>) -> Vec<String> {
        if self.doc_override.is_some() {
            return Vec::new();
        }
        let state = self.state.read(cx);
        let mut ids = Vec::new();
        if let Some(chat) = state.selected_chat_row() {
            ids.push(chat.device_id.clone());
        }
        if let Some(local) = state.local_device_id.clone()
            && !ids.contains(&local)
        {
            ids.push(local);
        }
        ids
    }

    fn generated_attachment_owner_ids(&self, owner: &str, cx: &Context<Self>) -> Vec<String> {
        let mut fallback = self.attachment_owner_ids(cx);
        if let Some(local) = &self.state.read(cx).local_device_id {
            fallback.push(local.clone());
        }
        generated_image_devices(owner, &fallback)
    }

    fn attachment_state(
        &mut self,
        device_ids: &[String],
        path: &str,
        expected_raster_mime: Option<&str>,
        cx: &mut Context<Self>,
    ) -> crate::attachments::AttachmentSnapshot {
        use crate::attachments::{
            AttachmentKey, AttachmentSnapshot, attachment_snapshot_for, begin_load_for,
        };
        for dev in device_ids {
            if let AttachmentSnapshot::Loaded(image) =
                attachment_snapshot_for(&AttachmentKey::new(dev, path, expected_raster_mime))
            {
                return AttachmentSnapshot::Loaded(image);
            }
        }
        let mut any_loading = false;
        let mut min_retry: Option<Duration> = None;
        for dev in device_ids {
            if begin_load_for(&AttachmentKey::new(dev, path, expected_raster_mime)) {
                self.spawn_attachment_load(
                    dev.clone(),
                    path.to_string(),
                    expected_raster_mime.map(str::to_owned),
                    cx,
                );
            }
            match attachment_snapshot_for(&AttachmentKey::new(dev, path, expected_raster_mime)) {
                AttachmentSnapshot::Loaded(image) => return AttachmentSnapshot::Loaded(image),
                AttachmentSnapshot::Loading => {
                    if expected_raster_mime.is_some() {
                        return AttachmentSnapshot::Loading;
                    }
                    any_loading = true;
                }
                AttachmentSnapshot::Error { retry_in } => {
                    min_retry = Some(min_retry.map_or(retry_in, |m| m.min(retry_in)));
                }
            }
        }
        if any_loading {
            return AttachmentSnapshot::Loading;
        }
        match min_retry {
            Some(retry_in) => {
                if let Some(dev) = device_ids.first() {
                    self.schedule_attachment_retry((dev.clone(), path.to_string()), retry_in, cx);
                }
                AttachmentSnapshot::Error { retry_in }
            }

            None => AttachmentSnapshot::Error {
                retry_in: Duration::MAX,
            },
        }
    }

    fn spawn_attachment_load(
        &mut self,
        device_id: String,
        path: String,
        expected_raster_mime: Option<String>,
        cx: &mut Context<Self>,
    ) {
        use crate::attachments::{
            AttachmentKey, read_attachment_image, store_error_for, store_loaded_for,
        };
        let key = AttachmentKey::new(&device_id, &path, expected_raster_mime.as_deref());
        let Some(engine) = self.state.read(cx).engine().cloned() else {
            store_error_for(&key);
            return;
        };
        let claim = crate::attachments::AttachmentLoadGuard(key.clone());
        let task_key = key.clone();
        let task = cx.spawn(async move |this, cx| {
            let _claim = claim;
            match read_attachment_image(
                &engine,
                cx.background_executor(),
                &path,
                expected_raster_mime.as_deref(),
            )
            .await
            {
                Some(loaded) => store_loaded_for(&task_key, loaded.name.into(), loaded.image),
                None => store_error_for(&task_key),
            }
            this.update(cx, |transcript, cx| {
                transcript.attachment_loads.remove(&task_key);
                cx.notify();
            })
            .ok();
        });
        self.attachment_loads.insert(key, task);
    }

    fn schedule_attachment_retry(
        &mut self,
        key: (String, String),
        delay: Duration,
        cx: &mut Context<Self>,
    ) {
        if delay == Duration::MAX || self.attachment_retries.contains_key(&key) {
            return;
        }
        let wake = key.clone();
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(delay + Duration::from_millis(60))
                .await;
            this.update(cx, |transcript, cx| {
                transcript.attachment_retries.remove(&wake);
                cx.notify();
            })
            .ok();
        });
        self.attachment_retries.insert(key, task);
    }

    fn open_chip_image(
        &mut self,
        path: &SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let device_ids = self.attachment_owner_ids(cx);
        if let crate::attachments::AttachmentSnapshot::Loaded(image) =
            self.attachment_state(&device_ids, path, None, cx)
        {
            let preview = crate::attachments::PreviewImage::new(image.name, image.image.clone());
            self.attachment_preview_return_focus = window.focused(cx);
            preview.viewer.reset();
            self.attachment_preview = Some(preview);
            window.focus(&self.attachment_preview_focus, cx);
            cx.notify();
        }
    }

    fn upload_status(&self, path: &str, cx: &Context<Self>) -> (bool, Option<u8>) {
        let sending = path.starts_with("pending://") || path.starts_with("pending/");
        let upload_id = path
            .strip_prefix("pending://")
            .and_then(|rest| rest.split_once('/'))
            .map(|(id, _)| id);
        let percent = upload_id
            .and_then(|id| self.state.read(cx).transfer_percent(id))
            .or_else(|| {
                sending
                    .then(|| self.state.read(cx).upload_progress_percent())
                    .flatten()
            });
        (sending, percent)
    }

    fn chip_overlays(
        &mut self,
        row_id: &SharedString,
        mentions: &[crate::composer::SentMentionSpan],
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Vec<ChipOverlay> {
        use crate::attachments::AttachmentSnapshot;
        if mentions.iter().all(|span| span.upload.is_none()) {
            return Vec::new();
        }
        let device_ids = self.attachment_owner_ids(cx);
        let mut overlays = Vec::new();
        for (ix, span) in mentions.iter().enumerate() {
            let Some(upload) = &span.upload else {
                continue;
            };
            let (sending, percent) = self.upload_status(upload, cx);
            let mut status = sending.then(|| match percent {
                Some(pct) => crate::loaders::upload_progress_arc(
                    pct,
                    CHIP_STATUS_SIZE,
                    theme.text_muted.opacity(0.35),
                    theme.text,
                ),
                None => crate::loaders::mini_glyph_spinner(
                    format!("chip-sending-{row_id}-{ix}"),
                    2.0,
                    theme.glyph,
                    cx.entity_id(),
                    cx,
                )
                .into_any_element(),
            });
            let mut open = None;
            if span.kind == crate::composer::ChipKind::Image {
                match self.attachment_state(&device_ids, upload, None, cx) {
                    AttachmentSnapshot::Loaded(_) => open = Some(upload.clone()),
                    AttachmentSnapshot::Error { .. } if !sending => {
                        status = Some(
                            crate::icons::icon(crate::icons::DANGER_TRIANGLE)
                                .size(px(CHIP_STATUS_SIZE - 2.0))
                                .text_color(theme.text_muted)
                                .into_any_element(),
                        );
                    }
                    _ => {}
                }
            }
            if open.is_some() || status.is_some() {
                overlays.push(ChipOverlay {
                    range: span.range.clone(),
                    open,
                    status,
                });
            }
        }
        overlays
    }

    fn tool_images_of(this: &mut Self) -> &mut crate::tool_images::ToolImages {
        &mut this.tool_images
    }

    fn image_host(&self, cx: &gpui::App) -> (Option<String>, Option<String>) {
        let state = self.state.read(cx);
        let chat = self
            .chat_id
            .as_deref()
            .and_then(|id| state.chats.iter().find(|chat| chat.id == id))
            .or_else(|| state.selected_chat_row());
        (
            chat.map(|chat| chat.device_id.clone()),
            chat.and_then(|chat| chat.cwd.clone()),
        )
    }

    fn hold_tool_images(
        &mut self,
        row_id: &SharedString,
        tools: &[ToolItem],
        opens: &[bool],
        folds: &[FoldState],
        cx: &mut Context<Self>,
    ) -> Vec<Option<Vec<(String, crate::tool_images::Thumb)>>> {
        if !tools.iter().any(chip_has_images) {
            return vec![None; tools.len()];
        }
        let (device, cwd) = self.image_host(cx);
        let loader = crate::tool_images::Loader {
            engine: self.state.read(cx).engine().cloned(),
            local_device: self.state.read(cx).local_device_id.clone(),
        };
        tools
            .iter()
            .enumerate()
            .map(|(ix, tool)| {
                if !chip_has_images(tool) {
                    return None;
                }
                let chip = SharedString::from(format!("{row_id}#d{ix}"));
                let tweening = folds[ix].epoch > 0
                    && folds[ix]
                        .toggled_at
                        .is_some_and(|at| at.elapsed() < FOLD_TWEEN_WINDOW);
                if !opens[ix] && !tweening {
                    self.tool_images.release(&chip, Self::tool_images_of, cx);
                    return None;
                }
                let keys: Vec<_> = tool
                    .images
                    .iter()
                    .map(|path| crate::tool_images::ImageKey {
                        device: device.clone().unwrap_or_default(),
                        path: crate::tool_images::resolve_path(path, cwd.as_deref()),
                    })
                    .collect();
                let paths: Vec<String> = keys.iter().map(|key| key.path.clone()).collect();
                let loader = if device.is_some() {
                    &loader
                } else {
                    &crate::tool_images::Loader {
                        engine: None,
                        local_device: None,
                    }
                };
                let thumbs = self
                    .tool_images
                    .hold(&chip, keys, loader, Self::tool_images_of, cx);
                Some(paths.into_iter().zip(thumbs).collect())
            })
            .collect()
    }

    fn release_departed_tool_images(&mut self, cx: &mut Context<Self>) {
        if self.tool_images.is_idle() {
            return;
        }
        let live: HashSet<&str> = self
            .rows
            .iter()
            .filter(|row| matches!(row.kind, RowKind::ToolGroup { .. }))
            .map(|row| row.id.as_ref())
            .collect();
        self.tool_images
            .retain_rows(|row| live.contains(row), Self::tool_images_of, cx);
    }

    fn render_tool_image_strip(
        &self,
        chip: &SharedString,
        images: Vec<(String, crate::tool_images::Thumb)>,
        collapses: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use crate::tool_images::Thumb;
        let devices: Rc<[String]> = self.image_host(cx).0.into_iter().collect();
        let frames = images.into_iter().enumerate().map(|(ix, (path, thumb))| {
            let name = SharedString::from(file_badge_name(&path).to_owned());
            let width = match &thumb {
                Thumb::Ready { aspect, .. } => {
                    (TOOL_IMAGE_HEIGHT * aspect).clamp(48.0, TOOL_IMAGE_MAX_WIDTH)
                }
                _ => TOOL_IMAGE_HEIGHT * 4.0 / 3.0,
            };
            let menu_devices = devices.clone();
            let frame = div()
                .id(SharedString::from(format!("{chip}-img{ix}")))
                .w(px(width))
                .h(px(TOOL_IMAGE_HEIGHT))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(8.0))
                .overflow_hidden()
                .border_1()
                .border_color(crate::theme::hairline(0.07))
                .bg(crate::theme::ink(0.035))
                .aria_label(name.clone())
                .on_mouse_down(
                    gpui::MouseButton::Right,
                    cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.open_image_menu(
                            path.clone(),
                            menu_devices.to_vec(),
                            event.position,
                            window,
                            cx,
                        );
                    }),
                );
            match thumb {
                Thumb::Ready { image, .. } => frame.child(
                    img(image)
                        .w(px(width - 2.0))
                        .h(px(TOOL_IMAGE_HEIGHT - 2.0))
                        .rounded(px(7.0))
                        .object_fit(ObjectFit::Contain),
                ),
                Thumb::Loading => frame
                    .text_size(px(TOOL_TEXT_SIZE))
                    .text_color(theme.text_faint)
                    .child("Loading image…"),
                Thumb::Failed => frame
                    .flex_col()
                    .gap(px(4.0))
                    .px(px(12.0))
                    .text_size(px(TOOL_TEXT_SIZE))
                    .text_color(theme.text_faint)
                    .child("Image unavailable")
                    .child(div().max_w_full().truncate().child(name)),
            }
        });
        div()
            .h(px(TOOL_IMAGE_STRIP_HEIGHT))
            .flex_none()
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(DETAIL_SEPARATOR))
                    .flex_none()
                    .when(!collapses, |line| line.bg(crate::theme::hairline(0.06))),
            )
            .child(
                div()
                    .id(SharedString::from(format!("{chip}-images")))
                    .h(px(TOOL_IMAGE_HEIGHT + 2.0 * TOOL_IMAGE_PAD))
                    .py(px(TOOL_IMAGE_PAD))
                    .when(!collapses, |strip| strip.px(px(TOOL_IMAGE_PAD)))
                    .flex()
                    .flex_row()
                    .gap(px(TOOL_IMAGE_PAD))
                    .overflow_x_scroll()
                    .children(frames),
            )
            .into_any_element()
    }

    fn open_image_menu(
        &mut self,
        path: String,
        devices: Vec<String>,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.image_menu.open(ImageMenu {
            path,
            devices,
            chat_image: None,
            position,
            active: None,
        });
        window.focus(&self.image_menu_focus, cx);
        cx.notify();
    }

    fn open_chat_image_menu(
        &mut self,
        request: &crate::reply_images::ReplyImageRequest,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.image_menu.open(ImageMenu {
            path: request.path.clone(),
            devices: vec![request.host.clone()],
            chat_image: Some((request.chat_id.clone(), request.mime)),
            position,
            active: None,
        });
        window.focus(&self.image_menu_focus, cx);
        cx.notify();
    }

    fn close_image_menu(&mut self, cx: &mut Context<Self>) {
        if self.image_menu.begin_close() {
            crate::popover::reap_popup(cx, |this: &mut Self| &mut this.image_menu);
            cx.notify();
        }
    }

    fn image_menu_key(&mut self, event: &gpui::KeyDownEvent, cx: &mut Context<Self>) {
        use crate::popover::MenuKey;
        let Some(menu) = self.image_menu.open_mut() else {
            return;
        };
        match crate::popover::classify_key(
            &event.keystroke.key,
            event.keystroke.modifiers.platform,
            event.keystroke.modifiers.control,
        ) {
            MenuKey::Escape => self.close_image_menu(cx),
            MenuKey::Up => menu.active = crate::popover::menu_step(menu.active, 2, -1),
            MenuKey::Down => menu.active = crate::popover::menu_step(menu.active, 2, 1),
            MenuKey::Enter => {
                if let Some(action) = menu.active {
                    self.dispatch_image_menu(action, cx);
                }
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn dispatch_image_menu(&mut self, action: usize, cx: &mut Context<Self>) {
        let Some(menu) = self.image_menu.as_open() else {
            return;
        };
        let (path, devices) = (menu.path.clone(), menu.devices.clone());
        let chat_image = menu.chat_image.clone();
        self.close_image_menu(cx);
        match action {
            0 => cx.write_to_clipboard(gpui::ClipboardItem::new_string(path)),
            1 => self.copy_image(path, devices, chat_image, cx),
            _ => {}
        }
    }

    fn copy_image(
        &mut self,
        path: String,
        devices: Vec<String>,
        chat_image: Option<(String, &'static str)>,
        cx: &mut Context<Self>,
    ) {
        let Some(engine) = self.state.read(cx).engine().cloned() else {
            return;
        };
        self.image_copy = Some(cx.spawn(async move |this, cx| {
            let executor = cx.background_executor().clone();
            for _device in &devices {
                let read = match &chat_image {
                    Some((chat, mime)) => {
                        crate::attachments::read_chat_image_bytes(
                            &engine, &executor, chat, &path, mime,
                        )
                        .await
                    }
                    None => {
                        crate::attachments::read_attachment_bytes(&engine, &executor, &path, None)
                            .await
                    }
                };
                if let Some((_, mime, bytes)) = read {
                    let format =
                        gpui::ImageFormat::from_mime_type(&mime).unwrap_or(gpui::ImageFormat::Png);

                    let bytes = if format == gpui::ImageFormat::Svg {
                        let svg = executor.spawn(async move {
                            usvg::Tree::from_data(&bytes, &crate::image_media::svg_options())
                                .map(|tree| tree.to_string(&usvg::WriteOptions::default()))
                        });
                        let Ok(svg) = svg.await else {
                            return;
                        };
                        svg.into_bytes()
                    } else {
                        bytes
                    };
                    let image = gpui::Image::from_bytes(format, bytes);
                    this.update(cx, |this, cx| {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_image(&image));
                        this.image_copy = None;
                    })
                    .ok();
                    return;
                }
            }
        }));
    }

    fn render_image_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.image_menu.get()?;
        let theme = Theme::of(cx).for_popup();
        let mut card = crate::popover::popover_card(&theme)
            .id("transcript-image-menu-card")
            .track_focus(&self.image_menu_focus)
            .role(gpui::Role::Menu)
            .w(px(190.0))
            .flex()
            .flex_col()
            .on_key_down(cx.listener(|this, event, _, cx| this.image_menu_key(event, cx)))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close_image_menu(cx)))
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation());
        for (index, (label, icon)) in [
            ("Copy path", crate::icons::COPY),
            ("Copy image", crate::icons::FILE_IMAGE),
        ]
        .into_iter()
        .enumerate()
        {
            let id = SharedString::from(format!("transcript-image-menu-{index}"));
            card = card.child(
                crate::popover::menu_row(&theme, menu.active == Some(index), id.clone())
                    .id(id)
                    .role(gpui::Role::MenuItem)
                    .aria_label(label)
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.dispatch_image_menu(index, cx)),
                    )
                    .child(
                        crate::icons::icon(icon)
                            .size(px(16.0))
                            .text_color(theme.text_muted),
                    )
                    .child(label),
            );
        }
        Some(crate::popover::menu_at(
            "transcript-image-menu",
            menu.position,
            card.into_any_element(),
            self.image_menu.closing_since(),
        ))
    }

    fn render_user_body(
        &mut self,
        row_id: &SharedString,
        row_ix: usize,
        text: SharedString,
        mentions: Arc<Vec<crate::composer::SentMentionSpan>>,
        markdown: Option<UserMarkdown>,
        theme: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let chip_overlays = self.chip_overlays(row_id, &mentions, theme, cx);
        let fold = self.user_folds.get(row_id).copied().unwrap_or_default();
        let expanded = fold.open.unwrap_or(false);
        let line_height =
            f32::from(crate::typography::ui_rems(USER_LINE_HEIGHT).to_pixels(window.rem_size()));
        let collapsed_h = USER_COLLAPSED_LINES as f32 * line_height;
        let measured_h = self
            .user_heights
            .entry(row_id.clone())
            .or_insert_with(|| Rc::new(Cell::new(0.0)))
            .clone();
        let measured = measured_h.get();
        let collapsible = text.lines().count() > USER_COLLAPSED_LINES
            || (measured > 0.0 && measured > collapsed_h + 0.5)
            || (measured == 0.0 && user_message_needs_collapse(&text));
        let full_h = measured_h.get().max(collapsed_h);
        if let Some(fold) = self.user_folds.get_mut(row_id) {
            fold.user_expansion_height = (full_h - collapsed_h).max(0.0);
        }

        let duration_ms = fold
            .duration_ms
            .max(user_resize_duration_ms(full_h - collapsed_h));
        let animating = collapsible
            && fold.epoch > 0
            && fold
                .toggled_at
                .is_some_and(|at| at.elapsed() < Duration::from_millis(duration_ms + 200))
            && !motion::reduced_motion(cx);

        let folded = collapsible && !expanded && !animating;

        let hold_key = row_id.clone();
        let hold_height = measured_h.clone();
        let hold_selection: Arc<str> = format!("{row_id}:u").into();
        let body = div()
            .id(SharedString::from(format!("{row_id}-body")))
            .when(collapsible, |el| {
                let down_key = hold_key.clone();
                let down_height = hold_height.clone();
                let down_selection = hold_selection.clone();
                el.on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        this.arm_user_hold(
                            down_key.clone(),
                            row_ix,
                            collapsed_h,
                            down_height.clone(),
                            down_selection.clone(),
                            cx,
                        );
                    }),
                )
                .on_mouse_up(
                    gpui::MouseButton::Left,
                    cx.listener(move |this, _, _, _| {
                        this.cancel_user_hold();
                    }),
                )
                .on_mouse_up_out(
                    gpui::MouseButton::Left,
                    cx.listener(move |this, _, _, _| {
                        this.cancel_user_hold();
                    }),
                )
                .on_mouse_move(cx.listener(|this, _, _, _| {
                    this.cancel_user_hold();
                }))
            })
            .child(match markdown {
                Some(UserMarkdown {
                    folded: Some(part), ..
                }) if folded => self.render_user_markdown(row_id, &part, None, theme, window, cx),
                Some(UserMarkdown { full, .. }) => self.render_user_markdown(
                    row_id,
                    &full,
                    Some(measured_h.clone()),
                    theme,
                    window,
                    cx,
                ),
                None => user_bubble_text(
                    row_id,
                    text,
                    mentions,
                    theme,
                    measured_h.clone(),
                    cx.entity_id(),
                    chip_overlays,
                    Rc::new(cx.listener(|this, path: &SharedString, window, cx| {
                        this.open_chip_image(path, window, cx);
                    })),
                ),
            });

        let fade = |clip: gpui::AnyElement| {
            crate::edge_fade::edge_faded(line_height * USER_FOLD_FADE_LINES, false, true, clip)
                .compose_vertical()
                .into_any_element()
        };
        let body: AnyElement = if animating {
            let from = fold.from;
            let to = if expanded { full_h } else { collapsed_h };
            let resize = user_resize_spec(full_h - collapsed_h);
            let clip = div()
                .overflow_hidden()
                .child(body)
                .with_animation(
                    SharedString::from(format!("{row_id}-user-resize-{}", fold.epoch)),
                    resize.animation(),
                    move |el, t| el.h(px(motion::lerp(from, to, t).max(0.0))),
                )
                .into_any_element();
            if expanded { clip } else { fade(clip) }
        } else if collapsible && !expanded {
            fade(
                div()
                    .h(px(collapsed_h))
                    .overflow_hidden()
                    .child(body)
                    .into_any_element(),
            )
        } else {
            body.into_any_element()
        };
        div()
            .relative()
            .child(body)
            .when(collapsible, |el| {
                el.child(self.render_user_expander(
                    row_id,
                    row_ix,
                    expanded,
                    collapsed_h,
                    measured_h,
                    theme,
                    cx,
                ))
            })
            .into_any_element()
    }

    fn workspace_root(&self, cx: &gpui::App) -> Option<SharedString> {
        let state = self.state.read(cx);
        self.chat_id
            .as_deref()
            .and_then(|chat_id| state.chats.iter().find(|chat| chat.id == chat_id))
            .or_else(|| state.selected_chat_row())
            .and_then(|chat| chat.cwd.as_deref())
            .map(SharedString::from)
    }

    fn render_user_markdown(
        &mut self,
        row_id: &SharedString,
        tree: &Arc<BlockTree>,
        measured_h: Option<Rc<Cell<f32>>>,
        theme: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let row_key = user_markdown_key(row_id);

        self.rendered_rows.insert(row_key.clone());
        let link = self.link_ui(cx);
        let tree = self.inline_code_tree(tree, link.as_ref(), cx);
        let code = tree
            .blocks
            .iter()
            .enumerate()
            .filter_map(|(ix, top)| self.code_uis_for(&row_key, &top.block, ix, cx))
            .flatten()
            .collect::<HashMap<_, _>>();
        let opts = RenderOptions {
            tasks: None,
            media: None,
            row_key: row_key.clone(),
            veil: None,
            cache: (!render_cache_disabled()).then(|| self.render_cache.clone()),
            now: Instant::now(),
            copy: Some(self.copy_ui_for(&row_key, cx)),
            link,
            workspace_root: self.workspace_root(cx),
            code: (!code.is_empty()).then_some(code),
            math: crate::settings::math_style(cx),
        };
        let highlight = self.code_highlight_for(&row_key, &tree, None, cx);
        let entity_id = cx.entity_id();
        div()
            .relative()
            .when_some(measured_h, |el, measured_h| {
                el.child(
                    canvas(
                        move |bounds, _, _| bounds.size.height,
                        move |_, height, _, cx| {
                            let height = f32::from(height);
                            if (measured_h.get() - height).abs() > 0.5 {
                                measured_h.set(height);
                                cx.notify(entity_id);
                            }
                        },
                    )
                    .absolute()
                    .size_full(),
                )
            })
            .child(render::render_tree(&tree, &opts, theme, window, &|ix| {
                highlight.get(&ix).cloned().flatten()
            }))
            .into_any_element()
    }

    fn render_agent_sender(
        &self,
        row_id: &SharedString,
        sender: &AgentSender,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .w_full()
            .pb(px(USER_CAPTION_GAP))
            .child(self.render_chat_caption(
                row_id,
                "Message from",
                Some(sender.chat_id.as_ref()),
                sender.title.clone(),
                true,
                theme,
                cx,
            ))
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_chat_caption(
        &self,
        row_id: &SharedString,
        lead: &'static str,
        chat_id: Option<&str>,
        fallback: SharedString,
        end: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ChatIdentity { title, mark, known } =
            chat_identity(self.state.read(cx), chat_id, &fallback);
        let chat_id = chat_id.unwrap_or_default().to_owned();
        div()
            .w_full()
            .min_w_0()
            .flex()
            .when(end, |el| el.justify_end())
            .when(!end, |el| el.justify_start())
            .child(
                user_caption(theme)
                    .id(SharedString::from(format!("{row_id}-chat")))
                    .max_w(px(self.content_width * 0.8))
                    .child(div().flex_none().child(lead))
                    .child(caption_label(title, Some(mark), theme.text_muted))
                    .when(known, |el| {
                        el.role(gpui::Role::Link)
                            .cursor_pointer()
                            .hover(|s| s.text_color(theme.text))
                            .on_click(cx.listener(move |_, _: &gpui::ClickEvent, _, cx| {
                                cx.emit(TranscriptEvent::OpenChat {
                                    chat_id: chat_id.clone(),
                                });
                            }))
                    }),
            )
            .into_any_element()
    }

    fn render_user_expander(
        &mut self,
        row_id: &SharedString,
        row_ix: usize,
        expanded: bool,
        collapsed_h: f32,
        measured_h: Rc<Cell<f32>>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let toggle_key = row_id.clone();
        let glyph = if expanded {
            crate::icons::ALT_ARROW_UP
        } else {
            crate::icons::ALT_ARROW_DOWN
        };
        let label = if expanded { "Show less" } else { "Show more" };
        let button = div()
            .id(SharedString::from(format!("{row_id}-expander")))
            .group("user-message-toggle")
            .role(gpui::Role::Button)
            .aria_label(if expanded {
                "Collapse message"
            } else {
                "Expand message"
            })
            .aria_expanded(expanded)
            .flex()
            .items_center()
            .gap(px(5.0))
            .text_size(crate::typography::ui_rems(14.0))
            .line_height(crate::typography::ui_rems(USER_LINE_HEIGHT))
            .text_color(theme.text_muted)
            .cursor_pointer()
            .hover(|s| s.text_color(theme.text))
            .child(label)
            .child(
                crate::icons::icon(glyph)
                    .size(px(12.0))
                    .text_color(theme.text_muted)
                    .group_hover("user-message-toggle", |s| s.text_color(theme.text)),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.toggle_user_fold(
                    toggle_key.clone(),
                    row_ix,
                    collapsed_h,
                    measured_h.get().max(collapsed_h),
                    motion::reduced_motion(cx),
                );
                cx.notify();
            }));
        div()
            .mt(px(USER_TOGGLE_GAP))
            .flex()
            .items_start()
            .child(button)
            .into_any_element()
    }

    fn reply_chat(&self, cx: &gpui::App) -> Option<crate::reply_images::ReplyChat> {
        if self.doc_override.is_some() {
            return None;
        }
        let id = self.chat_id.as_deref()?;
        let chat = self
            .state
            .read(cx)
            .chats
            .iter()
            .find(|chat| chat.id == id)?;
        Some(crate::reply_images::ReplyChat {
            id: chat.id.clone(),
            cwd: chat.cwd.clone(),
            host: chat.device_id.clone(),
        })
    }

    fn diagram_media(&mut self, cx: &Context<Self>) -> render::MediaUi {
        self.reply_images.borrow_mut().show(self.reply_chat(cx));
        let cache = self.diagrams.clone();
        let images = self.reply_images.clone();
        let owner = cx.weak_entity();
        let viewer = owner.clone();
        let media = self.diagram_media.get_or_insert_with(|| render::MediaUi {
            image: Some(Rc::new(move |image, id, theme| {
                use crate::reply_images::{ReplyImage, frame, sized};

                let row = SharedString::from(id.rsplit_once("-image-")?.0.to_owned());
                let element = match images.borrow_mut().lookup(&image.source, row)? {
                    ReplyImage::Loaded(loaded, request) => {
                        let (open, menu) = (viewer.clone(), viewer.clone());
                        sized(frame(id), &loaded.image, theme)
                            .debug_selector(|| "reply-image".into())
                            .on_mouse_down(
                                gpui::MouseButton::Right,
                                move |event: &gpui::MouseDownEvent, window, cx| {
                                    cx.stop_propagation();
                                    let _ = menu.update(cx, |this, cx| {
                                        this.open_chat_image_menu(
                                            &request,
                                            event.position,
                                            window,
                                            cx,
                                        )
                                    });
                                },
                            )
                            .on_click(move |_, window, cx| {
                                let preview = crate::attachments::PreviewImage::new(
                                    loaded.name.clone(),
                                    loaded.image.clone(),
                                );
                                let _ = open.update(cx, |this, cx| {
                                    this.open_image_preview(preview, window, cx)
                                });
                            })
                            .into_any_element()
                    }
                    ReplyImage::Loading => frame(id)
                        .text_color(theme.text_muted)
                        .child("Loading image…")
                        .into_any_element(),
                };
                Some(element)
            })),
            diagram: Some(Rc::new(move |code, id, _theme| {
                let lookup = cache.borrow_mut().request(code, &id);
                match lookup {
                    mermaid_cache::Lookup::Pending => render::DiagramView::Source,
                    mermaid_cache::Lookup::Failed(reason) => render::DiagramView::Failed(reason),
                    mermaid_cache::Lookup::Ready(media) => {
                        let show_source = cache.borrow().source_visible(&id);
                        let body = if show_source {
                            gpui::Empty.into_any_element()
                        } else {
                            let open = owner.clone();
                            let source = media.clone();
                            crate::image_media::preview_element(
                                &media,
                                format!("{id}-image").into(),
                                move |window, cx| {
                                    let _ = open.update(cx, |this, cx| {
                                        this.open_diagram_preview(source.clone(), window, cx)
                                    });
                                },
                            )
                        };
                        let toggle = owner.clone();
                        render::DiagramView::Diagram(render::DiagramUi {
                            body,
                            show_source,
                            toggle_source: Rc::new(move |_, cx| {
                                let _ = toggle.update(cx, |this, cx| {
                                    this.diagrams.borrow_mut().toggle_source(&id);
                                    let row = mermaid_cache::frame_row(&id).to_owned();
                                    this.diagram_layout_changed(&[row.into()], cx);
                                });
                            }),
                        })
                    }
                }
            })),
        });
        media.clone()
    }

    fn ensure_diagram_worker(&mut self, cx: &mut Context<Self>) {
        if self.diagram_worker.is_some() || !self.diagrams.borrow_mut().take_new_requests() {
            return;
        }
        self.diagram_worker = Some(cx.spawn(async move |this, cx| {
            loop {
                let job = this.update(cx, |this, cx| {
                    let job = this.diagrams.borrow_mut().next_job();
                    if job.is_none() {
                        this.diagram_worker = None;
                    }
                    job.map(|code| {
                        (
                            code,
                            crate::markdown::mermaid::Palette::from_theme(Theme::of(cx)),
                            crate::theme::style_generation(),
                        )
                    })
                });
                let Ok(Some((code, palette, style))) = job else {
                    return;
                };
                let source = code.clone();
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        let svg = crate::markdown::mermaid::render(&source, &palette)?;
                        crate::image_media::decode_image("image/svg+xml", svg.into_bytes())
                    })
                    .await;
                if this
                    .update(cx, |this, cx| this.finish_diagram(code, style, result, cx))
                    .is_err()
                {
                    return;
                }
            }
        }));
    }

    fn ensure_reply_image_loads(&mut self, cx: &mut Context<Self>) {
        let wanted = self.reply_images.borrow_mut().take_wanted();
        for request in wanted {
            if self.reply_image_loads.len() >= crate::reply_images::MAX_LOADS {
                return;
            }
            if self.reply_image_loads.contains_key(&request.key)
                || !crate::attachments::begin_load_for(&request.key)
            {
                continue;
            }
            self.spawn_reply_image_load(request, cx);
        }
    }

    fn spawn_reply_image_load(
        &mut self,
        request: crate::reply_images::ReplyImageRequest,
        cx: &mut Context<Self>,
    ) {
        use crate::attachments::{read_chat_image, store_error_for, store_loaded_for};
        let key = request.key.clone();
        let Some(engine) = self.state.read(cx).engine().cloned() else {
            store_error_for(&key);
            return;
        };
        let claim = crate::attachments::AttachmentLoadGuard(key.clone());
        let task = cx.spawn(async move |this, cx| {
            let _claim = claim;
            let loaded = read_chat_image(
                &engine,
                cx.background_executor(),
                &request.chat_id,
                &request.path,
                request.mime,
            )
            .await;
            let landed = loaded.is_some();
            match loaded {
                Some(loaded) => store_loaded_for(&request.key, loaded.name.into(), loaded.image),
                None => store_error_for(&request.key),
            }
            this.update(cx, |this, cx| {
                this.reply_image_loads.remove(&request.key);
                let rows = this.reply_images.borrow_mut().finish(&request.key, landed);
                this.diagram_layout_changed(&rows, cx);
                cx.notify();
            })
            .ok();
        });
        self.reply_image_loads.insert(key, task);
    }

    fn finish_diagram(
        &mut self,
        code: String,
        style: u32,
        result: Result<crate::image_media::MediaImage, String>,
        cx: &mut Context<Self>,
    ) {
        let Some((rows, released)) = self.diagrams.borrow_mut().finish(code, style, result) else {
            return;
        };
        crate::image_media::release_media(released, cx);
        self.diagram_layout_changed(&rows, cx);
    }

    fn diagram_layout_changed(&mut self, rows: &[SharedString], cx: &mut Context<Self>) {
        let mut changed = false;
        for (ix, row) in self.rows.iter().enumerate() {
            if rows.contains(&row.id) {
                self.list.remeasure_items(ix..ix + 1);
                changed = true;
            }
        }
        if !changed {
            return;
        }
        self.viewport_layout_revision = self.viewport_layout_revision.wrapping_add(1);
        if self.pinned {
            self.wake_spring();
        }
        if self.own_turn.is_some() {
            self.own_turn_kick = true;
        }
        cx.notify();
    }

    fn open_diagram_preview(
        &mut self,
        source: crate::image_media::MediaImage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_diagram_zoom(cx);
        let viewport = window.viewport_size();
        let available = mermaid_cache::MAX_RETAINED_BYTES
            .saturating_sub(self.diagrams.borrow().retained_bytes());
        let enlarged = source.enlarged(
            (
                f32::from(viewport.width) * 0.9,
                f32::from(viewport.height) * 0.85,
            ),
            window.scale_factor(),
            available,
            None,
        );
        self.attachment_preview_return_focus = window.focused(cx);
        self.attachment_preview = Some(
            crate::attachments::PreviewImage::new("Mermaid diagram", enlarged.image)
                .with_plate(crate::markdown::mermaid::Palette::plate(Theme::of(cx))),
        );
        self.diagram_zoom = Some(source);
        window.focus(&self.attachment_preview_focus, cx);
        cx.notify();
    }

    fn close_diagram_zoom(&mut self, cx: &mut gpui::App) {
        let Some(source) = self.diagram_zoom.take() else {
            return;
        };
        if let Some(preview) = self.attachment_preview.take()
            && !Arc::ptr_eq(&preview.image, &source.image)
        {
            cx.defer(move |cx| gpui::ImageSource::Image(preview.image).evict(None, cx));
        }
    }

    fn open_image_preview(
        &mut self,
        preview: crate::attachments::PreviewImage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.attachment_preview_return_focus = window.focused(cx);
        preview.viewer.reset();
        self.attachment_preview = Some(preview);
        window.focus(&self.attachment_preview_focus, cx);
        cx.notify();
    }

    fn render_generated_image(
        &mut self,
        row_id: &SharedString,
        owner: &str,
        path: &str,
        name: &str,
        mime_type: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use crate::attachments::AttachmentSnapshot;
        let devices = self.generated_attachment_owner_ids(owner, cx);
        let state = self.attachment_state(&devices, path, Some(mime_type), cx);
        let theme = Theme::of(cx).clone();
        let frame = crate::reply_images::frame(SharedString::from(format!("{row_id}-generated")));
        match state {
            AttachmentSnapshot::Loaded(loaded) => {
                let preview =
                    crate::attachments::PreviewImage::new(name.to_owned(), loaded.image.clone());
                let menu_path = path.to_owned();
                crate::reply_images::sized(frame, &loaded.image, &theme)
                    .on_mouse_down(
                        gpui::MouseButton::Right,
                        cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            this.open_image_menu(
                                menu_path.clone(),
                                devices.clone(),
                                event.position,
                                window,
                                cx,
                            );
                        }),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_image_preview(preview.clone(), window, cx)
                    }))
                    .into_any_element()
            }
            AttachmentSnapshot::Loading => frame
                .text_color(theme.text_muted)
                .child("Loading image…")
                .into_any_element(),
            AttachmentSnapshot::Error { .. } => frame
                .text_color(theme.text_muted)
                .child("Image unavailable")
                .into_any_element(),
        }
    }

    fn render_visual(
        &mut self,
        row_id: &SharedString,
        owner: &str,
        path: &str,
        title: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let link_ui = self.link_ui(cx);
        let frame = match self.visuals.get(row_id) {
            Some(frame) => frame.clone(),
            None => {
                let state = self.state.read(cx);
                let engine = state.engine().cloned();
                let frame = cx.new(|cx| {
                    crate::visuals::VisualFrame::new(
                        row_id.clone(),
                        title.to_owned(),
                        path.to_owned(),
                        engine,
                        cx,
                    )
                });

                let id = row_id.clone();
                cx.subscribe(
                    &frame,
                    move |this, _, _: &crate::visuals::VisualLayoutChanged, cx| {
                        this.diagram_layout_changed(std::slice::from_ref(&id), cx);
                    },
                )
                .detach();
                self.visuals.insert(row_id.clone(), frame.clone());
                frame
            }
        };
        frame.update(cx, |frame, _| frame.set_link_ui(link_ui));
        div().w_full().child(frame).into_any_element()
    }

    fn render_user_attachments(
        &mut self,
        row_id: &SharedString,
        atts: &[crate::attachments::UserImageAttachment],
        _window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use crate::attachments::AttachmentSnapshot;
        let glyph = Theme::of(cx).glyph;
        let device_ids = self.attachment_owner_ids(cx);
        let mut strip = div()
            .w_full()
            .min_w_0()
            .flex_none()
            .flex()
            .flex_row()
            .flex_wrap()
            .justify_end()
            .items_start()
            .gap(px(8.0))
            .px(px(4.0))
            .pt(px(4.0))
            .pb(px(6.0));
        for (aix, att) in atts.iter().enumerate() {
            if !crate::attachments::is_image_path(&att.path) {
                strip = strip.child(user_file_pill(&att.name, Theme::of(cx)));
                continue;
            }
            let state = self.attachment_state(&device_ids, &att.path, None, cx);

            let (sending, uploading) = self.upload_status(&att.path, cx);
            if let Some(appshot) = &att.appshot {
                let has_image = matches!(&state, AttachmentSnapshot::Loaded(_));
                let theme = Theme::of(cx).clone();
                let accent = theme.accent;
                let width = 240.0;
                let mut card = div()
                    .id(SharedString::from(format!("{row_id}-appshot-{aix}")))
                    .w(px(width))
                    .max_w_full()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .items_center()
                    .rounded(px(14.0))
                    .p(px(8.0))
                    .gap(px(6.0))
                    .hover(|style| style.bg(crate::theme::ink(0.045)));
                let image_frame = div()
                    .w_full()
                    .h(px(128.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.0))
                    .overflow_hidden();
                card = match state {
                    AttachmentSnapshot::Loaded(image) => {
                        let preview =
                            crate::attachments::PreviewImage::new(image.name, image.image.clone());
                        card.role(gpui::Role::Button)
                            .aria_label(format!(
                                "Preview {} Appshot: {}",
                                appshot.app_name,
                                appshot.title()
                            ))
                            .tab_index(0)
                            .cursor_pointer()
                            .focus_visible(move |style| style.border_2().border_color(accent))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.attachment_preview_return_focus = window.focused(cx);
                                preview.viewer.reset();
                                this.attachment_preview = Some(preview.clone());
                                window.focus(&this.attachment_preview_focus, cx);
                                cx.notify();
                            }))
                            .child(
                                image_frame.child(
                                    img(image.image)
                                        .w_full()
                                        .h(px(126.0))
                                        .rounded(px(5.0))
                                        .object_fit(ObjectFit::Contain),
                                ),
                            )
                    }
                    AttachmentSnapshot::Loading => card.child(
                        image_frame.child(
                            div()
                                .text_size(px(11.0))
                                .text_color(theme.text_muted)
                                .child(if sending {
                                    "Uploading Appshot…"
                                } else {
                                    "Loading Appshot…"
                                }),
                        ),
                    ),
                    AttachmentSnapshot::Error { .. } => card.child(
                        image_frame.child(
                            div()
                                .text_size(px(11.0))
                                .text_color(theme.text_muted)
                                .child(if sending {
                                    "Uploading Appshot…"
                                } else {
                                    "Appshot unavailable"
                                }),
                        ),
                    ),
                };
                card = card
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .max_w_full()
                            .child(
                                div()
                                    .size(px(24.0))
                                    .flex_none()
                                    .rounded(px(6.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(match crate::appshots::presentation_icon(appshot) {
                                        Some(icon) => img(icon)
                                            .size(px(24.0))
                                            .object_fit(ObjectFit::Contain)
                                            .into_any_element(),
                                        None => crate::icons::icon(crate::icons::MONITOR)
                                            .size(px(15.0))
                                            .text_color(theme.text_muted)
                                            .into_any_element(),
                                    }),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(11.0))
                                    .text_color(theme.text_muted)
                                    .child(SharedString::from(format!(
                                        "{} · Appshot",
                                        appshot.app_name
                                    ))),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .truncate()
                            .text_center()
                            .text_size(px(12.0))
                            .text_color(theme.text)
                            .child(SharedString::from(appshot.title().to_string())),
                    );
                if sending && (has_image || uploading.is_some()) {
                    card = card.child(
                        div()
                            .text_size(px(11.0))
                            .text_color(theme.text_muted)
                            .child(SharedString::from(
                                uploading
                                    .map(|pct| format!("Uploading {pct}%"))
                                    .unwrap_or_else(|| "Uploading…".into()),
                            )),
                    );
                }
                strip = strip.child(card);
                continue;
            }
            let frame = div()
                .flex_none()
                .w(px(ATT_THUMB_W))
                .h(px(ATT_THUMB_H))
                .rounded(px(8.0))
                .overflow_hidden();
            let thumb: AnyElement = match state {
                AttachmentSnapshot::Loaded(image) => {
                    let preview = crate::attachments::PreviewImage::new(
                        image.name.clone(),
                        image.image.clone(),
                    );
                    let (menu_path, menu_devices) = (att.path.clone(), device_ids.clone());
                    frame
                        .id(SharedString::from(format!("{row_id}#att{aix}")))
                        .on_mouse_down(
                            gpui::MouseButton::Right,
                            cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                this.open_image_menu(
                                    menu_path.clone(),
                                    menu_devices.clone(),
                                    event.position,
                                    window,
                                    cx,
                                );
                            }),
                        )
                        .relative()
                        .border_1()
                        .border_color(crate::theme::hairline(0.11))
                        .bg(crate::theme::ink(0.035))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.attachment_preview_return_focus = window.focused(cx);
                            preview.viewer.reset();
                            this.attachment_preview = Some(preview.clone());
                            window.focus(&this.attachment_preview_focus, cx);
                            cx.notify();
                        }))
                        .child(
                            img(image.image.clone())
                                .w(px(ATT_THUMB_W - 2.0))
                                .h(px(ATT_THUMB_H - 2.0))
                                .rounded(px(7.0))
                                .object_fit(ObjectFit::Cover),
                        )
                        .when(sending, |el| {
                            let pulse = motion::pulse_wave(motion::pulse_delta(
                                &motion::SPACE_PULSE,
                                cx.entity_id(),
                                cx,
                            ));
                            let indicator: AnyElement = match uploading {
                                Some(pct) => crate::loaders::upload_progress_ring(pct, 34.0),
                                None => crate::loaders::mini_glyph_spinner(
                                    format!("att-sending-{row_id}-{aix}"),
                                    3.0,
                                    glyph,
                                    cx.entity_id(),
                                    cx,
                                )
                                .into_any_element(),
                            };
                            el.child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .rounded(px(7.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .bg(gpui::hsla(0.0, 0.0, 0.0, 0.38 + 0.05 * pulse))
                                    .child(indicator),
                            )
                        })
                        .into_any_element()
                }

                AttachmentSnapshot::Error { .. } => frame
                    .border_1()
                    .border_dashed()
                    .border_color(crate::theme::hairline(0.14))
                    .bg(crate::theme::ink(0.025))
                    .into_any_element(),

                AttachmentSnapshot::Loading => frame
                    .border_1()
                    .border_color(crate::theme::hairline(0.08))
                    .bg(crate::theme::ink(0.055))
                    .opacity(
                        0.35 + 0.4
                            * motion::pulse_wave(motion::pulse_delta(
                                &motion::SPACE_PULSE,
                                cx.entity_id(),
                                cx,
                            )),
                    )
                    .into_any_element(),
            };
            strip = strip.child(thumb);
        }
        strip.into_any_element()
    }

    fn retry_send(&mut self, cx: &mut Context<Self>) {
        let Some(chat_id) = self.chat_id.clone() else {
            return;
        };
        self.state.update(cx, |s, cx| {
            s.retry_pending_send(&chat_id, chrono::Utc::now());
            cx.notify();
        });
    }

    fn render_working_trailer(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let now = chrono::Utc::now();

        let (sending, queued, elapsed_secs, seed, turn) = if let Some(doc_id) = &self.doc_override {
            if !self.doc_live {
                return None;
            }
            let state = self.state.read(cx);
            let last = state.sub_transcript(doc_id).last()?;
            let live =
                last.status == Some(MessageStatus::Streaming) || last.role == MessageRole::User;
            if !live {
                return None;
            }
            let elapsed = ((now.timestamp_millis() - last.created_at).max(0) / 1000) as i64;
            (false, false, elapsed, flavour_seed(doc_id), last.created_at)
        } else {
            let chat_id = self.chat_id.clone()?;

            if self.state.read(cx).send_undelivered(&chat_id, now) {
                let theme = Theme::of(cx).clone();
                return Some(
                    div()
                        .id("undelivered-retry")
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(Theme::SPACE_SM))
                        .pt(px(Theme::SPACE_LG))
                        .text_size(crate::typography::ui_rems(12.0))
                        .text_color(theme.danger)
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| this.retry_send(cx)))
                        .child(SharedString::from("Not delivered — click to retry"))
                        .into_any_element(),
                );
            }
            let (sending, queued, elapsed, turn) = {
                let state = self.state.read(cx);
                if state.indicator_for(&chat_id, now) != crate::state::Indicator::Working {
                    return None;
                }

                let turn_started = state.session_for(&chat_id).and_then(|s| s.started_at);
                let send_started = state.pending_send_started(&chat_id, now);
                let sending = sending_bridge(send_started, turn_started);

                let queued = sending && state.chat_link_at(&chat_id, now).send_would_queue();
                let elapsed = turn_started
                    .map(|t| now.signed_duration_since(t).num_seconds().max(0))
                    .unwrap_or(0);

                let turn = if sending { send_started } else { turn_started }
                    .map_or(0, |t| t.timestamp_millis());
                (sending, queued, elapsed, turn)
            };
            (sending, queued, elapsed, flavour_seed(&chat_id), turn)
        };
        if self.compact_mode && !sending && !queued && elapsed_secs > 0 {
            let entry_id = if let Some(doc_id) = &self.doc_override {
                self.state
                    .read(cx)
                    .sub_transcript(doc_id)
                    .last()
                    .map(|e| e.id.clone())
            } else {
                self.state
                    .read(cx)
                    .transcript
                    .iter()
                    .rev()
                    .find(|e| e.role == MessageRole::Assistant)
                    .map(|e| e.id.clone())
            };
            if let Some(entry_id) = entry_id {
                self.compact_last_elapsed.insert(entry_id, elapsed_secs);
            }
        }
        let word = if queued {
            "Queued — will send automatically"
        } else if sending {
            "Sending"
        } else {
            flavour_word(seed, elapsed_secs)
        };
        let theme = Theme::of(cx).clone();
        Some(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(Theme::SPACE_SM))
                .pt(px(Theme::SPACE_LG))
                .text_size(crate::typography::ui_rems(11.0))
                .child(crate::loaders::gradient_spinner(
                    "working-indicator",
                    &theme,
                    2.5,
                    cx.entity_id(),
                    cx,
                ))
                .child(
                    div()
                        .text_size(crate::typography::ui_rems(12.0))
                        .text_color(if queued {
                            theme.warning
                        } else {
                            theme.text_muted
                        })
                        .child(crate::roll_text::roll_text(
                            format!("working-word-{}-{turn}", cx.entity_id()),
                            SharedString::from(if queued {
                                word.to_string()
                            } else {
                                format!("{word}…")
                            }),
                            cx.reduce_motion(),
                        )),
                )
                .when(!sending, |el| {
                    el.child(
                        div()
                            .relative()
                            .top(px(1.0))
                            .text_color(theme.text_faint)
                            .child(crate::roll_text::roll_text(
                                format!("working-timer-{}-{turn}", cx.entity_id()),
                                SharedString::from(format_elapsed(elapsed_secs)),
                                cx.reduce_motion(),
                            )),
                    )
                })
                .into_any_element(),
        )
    }

    fn render_row(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(row) = self.rows.get(ix).cloned() else {
            return gpui::Empty.into_any_element();
        };
        self.rendered_rows.insert(row.id.clone());
        let theme = Theme::of(cx).clone();
        let workspace_root = self.workspace_root(cx);

        let top_gap = if ix == 0 {
            if self.doc_override.is_some() {
                Theme::SPACE_LG
            } else {
                Theme::TITLEBAR_HEIGHT + Theme::SPACE_LG + 10.0
            }
        } else {
            top_gap_for(ix.checked_sub(1).and_then(|i| self.rows.get(i)), &row)
        };

        let is_last = ix + 1 == self.rows.len();
        let bottom_pad = if is_last {
            self.bottom_clearance + Theme::TRANSCRIPT_FADE_BAND + 8.0
        } else {
            0.0
        };

        let trailer = (ix + 1 == self.rows.len())
            .then(|| self.render_working_trailer(cx))
            .flatten();

        let inner: AnyElement = match &row.kind {
            RowKind::User {
                text,
                mentions,
                markdown,
                attachments,
                badges,
                sender,
                pending,
            } => {
                let attachments = attachments.clone();
                let badges = badges.clone();
                let text = text.clone();
                let mentions = mentions.clone();
                let markdown = markdown.clone();
                let pending = *pending;

                let mut column = div().w_full().flex().flex_col();
                if let Some(sender) = sender {
                    column = column.child(self.render_agent_sender(&row.id, sender, &theme, cx));
                }
                if !attachments.is_empty() {
                    column = column.child(self.render_user_attachments(
                        &row.id,
                        &attachments,
                        window,
                        cx,
                    ));
                }
                if !badges.is_empty() {
                    column = column.child(
                        div()
                            .w_full()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .justify_end()
                            .items_center()
                            .gap(px(6.0))
                            .pb(px(6.0))
                            .children(badges.iter().enumerate().map(|(bix, badge)| {
                                crate::badges::render(
                                    SharedString::from(format!("{}#badge{bix}", row.id)),
                                    badge,
                                    &theme,
                                )
                            })),
                    );
                }
                if !text.is_empty() {
                    column = column.child(
                        div().w_full().flex().justify_end().child(
                            div()
                                .min_w_0()
                                .max_w(px(self.content_width * 0.8))
                                .bg(crate::theme::user_bubble_bg())
                                .rounded(px(Theme::BUBBLE_RADIUS))
                                .px(px(16.0))
                                .py(px(10.0))
                                .text_size(crate::typography::ui_rems(14.0))
                                .line_height(crate::typography::ui_rems(USER_LINE_HEIGHT))
                                .text_color(theme.text)
                                .when(pending, |el| el.opacity(0.65))
                                .child(self.render_user_body(
                                    &row.id, ix, text, mentions, markdown, &theme, window, cx,
                                )),
                        ),
                    );
                }
                column.into_any_element()
            }
            RowKind::SentMessage {
                to,
                pending,
                failed,
            } => {
                let chat = {
                    let state = self.state.read(cx);
                    let chats: Vec<(&str, Option<&str>)> = state
                        .chats
                        .iter()
                        .map(|chat| (chat.id.as_str(), chat.title.as_deref()))
                        .collect();
                    space_proto::agent_messages::resolve_chat_key(to, &chats).map(str::to_owned)
                };
                let lead = if *failed {
                    "Couldn't message"
                } else {
                    "Message to"
                };
                div()
                    .w_full()
                    .when(*pending, |el| el.opacity(0.65))
                    .child(self.render_chat_caption(
                        &row.id,
                        lead,
                        chat.as_deref(),
                        to.clone(),
                        false,
                        &theme,
                        cx,
                    ))
                    .into_any_element()
            }
            RowKind::Markdown { tree, block_ix } => {
                let link = self.link_ui(cx);
                let tree = self.inline_code_tree(tree, link.as_ref(), cx);
                let Some(top) = tree.blocks.get(*block_ix) else {
                    return gpui::Empty.into_any_element();
                };
                let code = self.code_uis_for(&row.id, &top.block, *block_ix, cx);
                let opts = RenderOptions {
                    tasks: None,
                    media: Some(self.diagram_media(cx)),
                    row_key: row.id.clone(),
                    veil: None,
                    cache: (!render_cache_disabled()).then(|| self.render_cache.clone()),
                    now: Instant::now(),
                    copy: Some(self.copy_ui_for(&row.id, cx)),
                    link,
                    workspace_root: workspace_root.clone(),
                    code,
                    math: crate::settings::math_style(cx),
                };
                let highlight = self.code_highlight_for(&row.id, &tree, Some(*block_ix), cx);
                render::render_block(
                    &top.block,
                    *block_ix,
                    *block_ix,
                    &opts,
                    &theme,
                    window,
                    highlight
                        .get(block_ix)
                        .and_then(|o| o.as_deref())
                        .map(|document| document.lines.as_slice()),
                )
            }
            RowKind::LiveMarkdown { tree, block_ix } => {
                let link = self.link_ui(cx);
                let tree = self.inline_code_tree(tree, link.as_ref(), cx);
                let Some(top) = tree.blocks.get(*block_ix) else {
                    return gpui::Empty.into_any_element();
                };
                let code = self.code_uis_for(&row.id, &top.block, *block_ix, cx);

                let reduced_motion = motion::reduced_motion(cx);
                if reduced_motion {
                    self.veils.remove(&row.id);
                    self.veil_baseline.insert(row.id.clone());
                }
                let seed_history = !self.veils.contains_key(&row.id)
                    && self.historical_markdown.contains_key(&row.id);
                let veil = (!reduced_motion).then(|| {
                    self.veils
                        .entry(row.id.clone())
                        .or_insert_with(|| {
                            if seed_history || self.veil_baseline.contains(&row.id) {
                                Rc::new(RefCell::new(RowVeil::seeded()))
                            } else {
                                Rc::default()
                            }
                        })
                        .clone()
                });

                let settled = self
                    .rows
                    .get(ix + 1)
                    .is_some_and(|next| next.entry_id == row.entry_id);
                let opts = RenderOptions {
                    tasks: None,
                    media: settled.then(|| self.diagram_media(cx)),
                    row_key: row.id.clone(),
                    veil: veil.clone(),
                    cache: (!render_cache_disabled()).then(|| self.render_cache.clone()),
                    now: Instant::now(),
                    copy: Some(self.copy_ui_for(&row.id, cx)),
                    link,
                    workspace_root: workspace_root.clone(),
                    code,
                    math: crate::settings::math_style(cx),
                };
                if seed_history && let Some(veil) = &veil {
                    let historical = &self.historical_markdown[&row.id];
                    if let RowKind::LiveMarkdown { tree, block_ix } = &historical.kind
                        && let Some(top) = tree.blocks.get(*block_ix)
                    {
                        let seed_opts = RenderOptions {
                            cache: None,
                            link: None,

                            media: None,
                            ..opts.clone()
                        };
                        let _ = render::render_block(
                            &top.block, *block_ix, *block_ix, &seed_opts, &theme, window, None,
                        );
                        veil.borrow_mut().finish_seeding();
                    }
                }
                let highlight = self.code_highlight_for(&row.id, &tree, Some(*block_ix), cx);
                let timer = frame_stats_enabled().then(Instant::now);
                let el = render::render_block(
                    &top.block,
                    *block_ix,
                    *block_ix,
                    &opts,
                    &theme,
                    window,
                    highlight
                        .get(block_ix)
                        .and_then(|o| o.as_deref())
                        .map(|document| document.lines.as_slice()),
                );
                if let Some(start) = timer {
                    record_live_frame_us(start.elapsed().as_micros() as u64);
                }

                if let Some(veil) = &veil {
                    veil.borrow_mut().finish_seeding();
                }

                if veil.is_some_and(|v| v.borrow().is_fading()) {
                    motion::pulse_lease(cx.entity_id(), cx);
                }
                el
            }
            RowKind::ToolGroup {
                tools,
                auto_open,
                summary,
                worked_secs,
                compact_shell,
            } => self.render_tool_group(
                &row.id,
                tools,
                summary,
                *auto_open,
                *worked_secs,
                *compact_shell,
                &theme,
                cx,
            ),
            RowKind::InputChip { header, outcome } => input_chip(header.clone(), outcome, &theme),
            RowKind::GeneratedImage {
                owner,
                path,
                name,
                mime_type,
            } => self.render_generated_image(&row.id, owner, path, name, mime_type, cx),
            RowKind::Visual { owner, path, title } => {
                self.render_visual(&row.id, owner, path, title, cx)
            }
            RowKind::ErrorChip { message } => {
                let problem = space_proto::run_errors::provider_problem(message);
                let sign_in = self
                    .chat_id
                    .clone()
                    .filter(|_| problem.is_some())
                    .map(|chat_id| {
                        let chat_id = chat_id.to_string();
                        cx.listener(move |_, _: &gpui::ClickEvent, _, cx| {
                            cx.emit(TranscriptEvent::SignIn {
                                chat_id: chat_id.clone(),
                            });
                        })
                    });
                error_chip(message.clone(), problem, sign_in, &theme)
            }
            RowKind::ForkMarker { source_title, .. } => fork_marker(source_title.clone(), &theme),
            RowKind::SwitchMarker {
                from,
                to,
                from_harness,
                to_harness,
            } => switch_marker(from.clone(), to.clone(), *from_harness, *to_harness, &theme),
        };

        self.ensure_diagram_worker(cx);
        self.ensure_reply_image_loads(cx);

        let is_user_row = matches!(row.kind, RowKind::User { .. });
        let hovered = self
            .hovered_entry
            .as_ref()
            .is_some_and(|(_, entry)| entry == &row.entry_id);
        let copied_message = self.copied_message.as_ref() == Some(&row.entry_id);
        let copy_text = row.copy_text.clone();
        let copy_entry_id = row.entry_id.clone();
        let strip = row.timestamp.map(|ms| {
            let timestamp = div()
                .text_size(crate::typography::ui_rems(12.0))
                .text_color(theme.text_muted.opacity(0.55))
                .child(SharedString::from(format_timestamp(ms, &chrono::Local)));
            let copy = copy_text.map(|text| {
                let entry_id = copy_entry_id.clone();
                let fade_key = format!("copy-message-hover-{entry_id}");
                div()
                    .id(SharedString::from(format!("copy-message-{entry_id}")))
                    .size(px(Theme::SPACE_MD * 2.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(Theme::CONTROL_RADIUS))
                    .cursor_pointer()
                    .bg(motion::hover_blend(
                        &fade_key,
                        gpui::transparent_black(),
                        crate::theme::ink(0.08),
                    ))
                    .on_hover(motion::hover_listener(fade_key))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.copy_message(entry_id.clone(), text.clone(), cx)
                    }))
                    .tooltip(crate::settings::widgets::text_tooltip("Copy message"))
                    .child(
                        crate::icons::icon(if copied_message {
                            crate::icons::CHECK
                        } else {
                            crate::icons::COPY
                        })
                        .size(px(14.0))
                        .text_color(theme.text_muted),
                    )
            });
            let metadata = div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(Theme::SPACE_SM));
            let metadata = metadata.child(timestamp).children(copy);
            div()
                .h(px(Theme::SPACE_SM + Theme::SPACE_MD * 2.0))
                .pt(px(Theme::SPACE_SM))
                .w_full()
                .flex()
                .items_center()
                .when(is_user_row, |el| el.justify_end())
                .when(hovered, |el| {
                    el.child(motion::fade_quick(
                        SharedString::from(format!("meta-{}", row.id)),
                        metadata,
                    ))
                })
        });
        let entry_id = row.entry_id.clone();
        let row_id = row.id.clone();
        let outer = div()
            .id(row.id.clone())
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                if *hovered {
                    let next = Some((row_id.clone(), entry_id.clone()));
                    if this.hovered_entry != next {
                        let entry_changed = this
                            .hovered_entry
                            .as_ref()
                            .is_none_or(|(_, entry)| entry != &entry_id);
                        this.hovered_entry = next;
                        if entry_changed {
                            cx.notify();
                        }
                    }
                } else if this
                    .hovered_entry
                    .as_ref()
                    .is_some_and(|(row, _)| row == &row_id)
                {
                    this.hovered_entry = None;
                    cx.notify();
                }
            }))
            .w_full()
            .flex()
            .justify_center()
            .pt(px(top_gap))
            .pb(px(bottom_pad))
            .pl(px(48.0))
            .pr(px(48.0 + self.right_reserve))
            .child(
                div()
                    .w_full()
                    .max_w(px(self.content_width))
                    .min_w_0()
                    .child(inner)
                    .children(strip)
                    .children(trailer),
            );
        let Some(work_id) = row.compact_fold.clone() else {
            return outer.into_any_element();
        };

        let probe = self
            .compact_fold_heights
            .entry(row.id.clone())
            .or_insert_with(|| Rc::new(Cell::new(0.0)))
            .clone();
        let body = div().relative().flex_none().w_full().child(outer).child(
            canvas(
                move |bounds, _, _| {
                    let height = f32::from(bounds.size.height);
                    if (probe.get() - height).abs() > 0.5 {
                        probe.set(height);
                    }
                },
                |_, _, _, _| (),
            )
            .absolute()
            .inset_0(),
        );
        let fold = self.folds.get(&work_id).copied().unwrap_or_default();
        let open = fold.open.unwrap_or(false);
        let reduce_motion = motion::reduced_motion(cx);
        let now = Instant::now();
        let animating = !reduce_motion
            && fold
                .toggled_at
                .is_some_and(|at| at.elapsed() < TOOL_FOLD.total());
        if !animating {
            return if open {
                body.into_any_element()
            } else {
                gpui::Empty.into_any_element()
            };
        }
        let (prefix, own, total) =
            compact_fold_geometry(&self.rows, &self.compact_fold_heights, &work_id, ix);
        let clip = (compact_body_height(fold, total, reduce_motion, now) - prefix).clamp(0.0, own);
        if own > 0.0 && clip >= own {
            return body.into_any_element();
        }
        if own > 0.0 && clip <= 0.0 {
            return gpui::Empty.into_any_element();
        }
        let view = cx.entity_id();
        div()
            .relative()
            .w_full()
            .overflow_hidden()
            .h(px(clip))
            .child(body)
            .child(
                canvas(
                    |_, _, _| (),
                    move |_, _, window, _| {
                        window.on_next_frame(move |_, cx| cx.notify(view));
                    },
                )
                .absolute()
                .inset_0(),
            )
            .into_any_element()
    }

    fn copy_message(&mut self, entry_id: SharedString, text: SharedString, cx: &mut Context<Self>) {
        cx.stop_propagation();
        cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
        self.copied_message = Some(entry_id);
        self.copied_message_clear = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1200))
                .await;
            this.update(cx, |this, cx| {
                this.copied_message = None;
                this.copied_message_clear = None;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn copy_ui_for(&self, row_id: &SharedString, cx: &mut Context<Self>) -> render::CopyUi {
        let copied_ix = self
            .copied_code
            .as_ref()
            .filter(|(id, _)| id == row_id)
            .map(|(_, ix)| *ix);
        let row_key = row_id.clone();
        let entity = cx.weak_entity();
        let handler: Rc<dyn Fn(usize, SharedString, &mut Window, &mut gpui::App)> =
            Rc::new(move |ix, code, _window, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(code.to_string()));
                let row_key = row_key.clone();
                entity
                    .update(cx, |this, cx| {
                        this.copied_code = Some((row_key, ix));
                        this.copied_clear = Some(cx.spawn(async move |this, cx| {
                            cx.background_executor()
                                .timer(Duration::from_millis(1200))
                                .await;
                            this.update(cx, |this, cx| {
                                this.copied_code = None;
                                this.copied_clear = None;
                                cx.notify();
                            })
                            .ok();
                        }));
                        cx.notify();
                    })
                    .ok();
            });
        render::CopyUi { handler, copied_ix }
    }

    fn code_ui_for(
        &mut self,
        row_id: &SharedString,
        block_ix: usize,
        cx: &mut Context<Self>,
    ) -> render::CodeUi {
        let key: SharedString = format!("{row_id}#code{block_ix}").into();
        let runtime = self.code_fences.entry(key.clone()).or_default();
        render::code_ui_for(
            key,
            crate::settings::current(cx).code_fences_fit_content,
            runtime,
            cx.weak_entity(),
            |transcript| &mut transcript.code_fences,
        )
    }
    fn code_uis_for(
        &mut self,
        row_id: &SharedString,
        block: &Block,
        block_ix: usize,
        cx: &mut Context<Self>,
    ) -> Option<HashMap<usize, render::CodeUi>> {
        let indices = render::code_block_indices(block, block_ix);
        (!indices.is_empty()).then(|| {
            indices
                .into_iter()
                .map(|ix| (ix, self.code_ui_for(row_id, ix, cx)))
                .collect()
        })
    }

    fn code_highlight_for(
        &mut self,
        row_id: &SharedString,
        tree: &Arc<BlockTree>,
        only: Option<usize>,
        cx: &mut Context<Self>,
    ) -> HashMap<usize, Option<Arc<space_syntax::HighlightedDocument>>> {
        let mut out = HashMap::new();
        for (ix, top) in tree.blocks.iter().enumerate() {
            if only.is_some_and(|o| o != ix) {
                continue;
            }
            if let Block::CodeBlock { language, code } = &top.block
                && let Some(lang) = language
                    .as_deref()
                    .and_then(space_syntax::language_for_alias)
            {
                out.insert(
                    ix,
                    self.highlights.request(row_id.clone(), ix, lang, code, cx),
                );
            }
        }
        out
    }

    fn tool_diff_highlight_for(
        &mut self,
        row_id: &SharedString,
        tool_ix: usize,
        detail: &ToolDetail,
        cx: &mut Context<Self>,
    ) -> Option<Arc<crate::changes::DiffHighlights>> {
        let ToolDetail::Diff {
            file,
            old_text,
            new_text,
        } = detail
        else {
            return None;
        };
        let cache_row: SharedString = format!("{row_id}#tool-diff-{tool_ix}").into();
        let old = match old_text {
            Some(source) => {
                let path = file.old_path.as_deref().unwrap_or(&file.path);
                let lang = space_syntax::language_for_path(path)?;
                Some(
                    self.highlights
                        .request(cache_row.clone(), 0, lang, source, cx)?,
                )
            }
            None => None,
        };
        let new = match new_text {
            Some(source) => {
                let lang = space_syntax::language_for_path(&file.path)?;
                Some(self.highlights.request(cache_row, 1, lang, source, cx)?)
            }
            None => None,
        };
        Some(Arc::new(crate::changes::DiffHighlights { old, new }))
    }

    fn render_tool_group(
        &mut self,
        row_id: &SharedString,
        tools: &Arc<Vec<ToolItem>>,
        summary: &SharedString,
        auto_open: bool,
        worked_secs: Option<i64>,
        compact_shell: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut fold = self.folds.get(row_id).copied().unwrap_or_default();
        let file_opener = self.tool_file_opener(cx);

        let collapses = self.compact_mode || tool_group_collapses(tools);
        let arrival_pending = !cx.reduce_motion()
            && self.tool_group_reveals.get(row_id).is_some_and(|reveal| {
                reveal.starts.iter().flatten().any(|start| {
                    Instant::now()
                        .checked_duration_since(*start)
                        .unwrap_or_default()
                        < TOOL_CONNECTOR_REVEAL.total()
                })
            });

        let effective_auto_open = auto_open || (arrival_pending && !self.compact_mode);
        let open = !collapses || fold.open.unwrap_or(effective_auto_open);

        if collapses && !compact_shell {
            let reveal = self.tool_group_reveals.entry(row_id.clone()).or_default();
            if reveal
                .rendered_open
                .is_some_and(|previous| previous != open)
            {
                fold.from = reveal.rendered_height;
                fold.toggled_at = Some(Instant::now());
                fold.disclosure_at = fold.toggled_at;
                self.folds.insert(row_id.clone(), fold);
            }
            reveal.rendered_open = Some(open);
        }

        let active =
            collapses && (auto_open || (self.compact_mode && tools.iter().any(|t| !t.resolved)));
        if self.compact_mode && active {
            self.compact_live_entries.insert(row_id.clone());
        }
        let worked_secs = worked_secs.filter(|_| self.compact_mode);
        if worked_secs.is_some() && self.compact_live_entries.remove(row_id) {
            self.compact_worked_fade_at
                .insert(row_id.clone(), Instant::now());
        }
        let animate_worked = self
            .compact_worked_fade_at
            .get(row_id)
            .is_some_and(|at| at.elapsed() < motion::FADE_IN.total());
        let worked_fade_t = match worked_secs {
            Some(_) if animate_worked && !cx.reduce_motion() => self
                .compact_worked_fade_at
                .get(row_id)
                .map(|at| {
                    motion::FADE_IN.progress(
                        at.elapsed().as_secs_f32() / motion::FADE_IN.total().as_secs_f32(),
                    )
                })
                .unwrap_or(1.0),
            Some(_) => 1.0,
            None => 0.0,
        };

        let body_visible = open
            || (!cx.reduce_motion()
                && fold
                    .toggled_at
                    .is_some_and(|at| at.elapsed() < TOOL_FOLD.total()));
        let tools = if body_visible {
            tools.as_slice()
        } else {
            self.tool_images
                .release_row(row_id, Self::tool_images_of, cx);
            &[]
        };

        let details: Vec<Option<Arc<ToolDetail>>> = tools
            .iter()
            .map(|tool| {
                if is_spawn_link(tool) {
                    return None;
                }
                tool.detail.clone()
            })
            .collect();

        let invocations: Vec<Option<Arc<ToolDetail>>> = tools
            .iter()
            .map(|tool| tool.invocation.clone().filter(|_| !is_spawn_link(tool)))
            .collect();

        let detail_folds: Vec<FoldState> = details
            .iter()
            .zip(&invocations)
            .enumerate()
            .map(|(ix, (detail, invocation))| {
                if detail.is_none() && invocation.is_none() && !chip_has_images(&tools[ix]) {
                    return FoldState::default();
                }
                self.tool_details
                    .get(&SharedString::from(format!("{row_id}#d{ix}")))
                    .copied()
                    .unwrap_or_default()
            })
            .collect();
        let detail_opens: Vec<bool> = details
            .iter()
            .zip(&invocations)
            .zip(&detail_folds)
            .zip(tools.iter())
            .map(|(((detail, invocation), fold), tool)| {
                let default_open =
                    tool.kind == ToolItemKind::Thought && !tool.resolved && !self.compact_mode;
                (detail.is_some() || invocation.is_some() || chip_has_images(tool))
                    && fold.open.unwrap_or(default_open)
            })
            .collect();

        let chip_images = self.hold_tool_images(row_id, tools, &detail_opens, &detail_folds, cx);
        let detail_highlights: Vec<Option<Arc<crate::changes::DiffHighlights>>> = details
            .iter()
            .enumerate()
            .map(|(ix, detail)| {
                detail
                    .as_deref()
                    .filter(|_| detail_opens[ix])
                    .and_then(|detail| self.tool_diff_highlight_for(row_id, ix, detail, cx))
            })
            .collect();
        let base_row_height = if collapses {
            TOOL_TREE_ROW_HEIGHT
        } else {
            CHIP_HEIGHT
        };
        let mut motion_active = false;
        let row_heights: Vec<f32> = details
            .iter()
            .zip(&invocations)
            .zip(&detail_opens)
            .zip(&detail_folds)
            .zip(tools.iter())
            .map(|((((detail, invocation), open), fold), tool)| {
                if is_spawn_link(tool) {
                    return CHIP_HEIGHT;
                }
                let target = if *open {
                    base_row_height
                        + invocation.as_deref().map_or(0.0, detail_height)
                        + if chip_has_images(tool) {
                            TOOL_IMAGE_STRIP_HEIGHT
                        } else {
                            0.0
                        }
                        + detail.as_deref().map_or(0.0, detail_height)
                } else {
                    base_row_height
                };
                if !cx.reduce_motion() {
                    if let Some(at) = fold.toggled_at {
                        let t = TOOL_FOLD
                            .curve
                            .eval(at.elapsed().as_secs_f32() / TOOL_FOLD.total().as_secs_f32());
                        if t < 1.0 {
                            motion_active = true;
                        }
                        return motion::lerp(
                            fold.from + base_row_height - CHIP_CARD_HEIGHT,
                            target,
                            t,
                        );
                    }
                }
                target
            })
            .collect();
        let reduce_motion = cx.reduce_motion();
        let now = Instant::now();
        let reveal_progress: Vec<f32> = (0..tools.len())
            .map(|ix| {
                let start = self
                    .tool_group_reveals
                    .get(row_id)
                    .and_then(|reveal| reveal.starts.get(ix))
                    .copied()
                    .flatten();
                tool_row_reveal_progress(start, now, reduce_motion)
            })
            .collect();
        let connector_progress: Vec<f32> = (0..tools.len())
            .map(|ix| {
                let start = self
                    .tool_group_reveals
                    .get(row_id)
                    .and_then(|reveal| reveal.starts.get(ix))
                    .copied()
                    .flatten();
                tool_connector_reveal_progress(start, now, reduce_motion)
            })
            .collect();
        let header_reveal = tool_row_reveal_progress(
            self.tool_group_reveals
                .get(row_id)
                .and_then(|reveal| reveal.header_started_at),
            now,
            reduce_motion,
        );
        if header_reveal < 1.0
            || reveal_progress.iter().any(|progress| *progress < 1.0)
            || connector_progress.iter().any(|progress| *progress < 1.0)
        {
            motion_active = true;
        }
        let revealed_height = CHIPS_TOP_PAD
            + row_heights
                .iter()
                .zip(&reveal_progress)
                .map(|(height, progress)| height * progress)
                .sum::<f32>();
        let viewport_height = revealed_height;
        let target = if open { viewport_height } else { 0.0 };
        let shimmer_phase = if active && !reduce_motion {
            motion::pulse_lease(cx.entity_id(), cx);
            self.tool_group_reveals
                .get(row_id)
                .and_then(|reveal| reveal.shimmer_started_at)
                .map(|start| tool_title_shimmer_phase(start, now))
        } else {
            None
        };
        let disclosure_progress = if reduce_motion {
            if open { 1.0 } else { 0.0 }
        } else {
            tool_disclosure_progress(open, fold, now)
        };

        let rolled_summary = crate::roll_text::rolling(
            format!("tool-group-title-{row_id}"),
            summary.clone(),
            reduce_motion,
        );
        let toggle_id = row_id.clone();

        let header = div()
            .id(SharedString::from(format!("{row_id}-hdr")))
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .pr(px(4.0))
            .h(px(TOOL_GROUP_HEADER_HEIGHT))
            .cursor_pointer()
            .text_size(px(TOOL_LABEL_SIZE))
            .line_height(px(TOOL_LABEL_LINE_HEIGHT))
            .text_color(theme.text_muted)
            .hover(|s| s.text_color(theme.text))
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.toggle_fold(toggle_id.clone(), viewport_height, effective_auto_open, cx);
                cx.notify();
            }))
            .child(
                div().w(px(22.0)).h(px(18.0)).flex_none().relative().child(
                    crate::icons::icon(crate::icons::ALT_ARROW_DOWN)
                        .absolute()
                        .left(px(ACTIVITY_TRUNK_X - 7.0))
                        .top(px(2.0))
                        .size(px(14.0))
                        .with_transformation(gpui::Transformation::rotate(gpui::radians(
                            -std::f32::consts::FRAC_PI_2 * (1.0 - disclosure_progress),
                        )))
                        .text_color(theme.text_muted),
                ),
            )
            .child(
                div()
                    .min_w_0()
                    .h(px(TOOL_LABEL_LINE_HEIGHT))
                    .flex()
                    .items_center()
                    .overflow_hidden()
                    .child(match worked_secs {
                        Some(secs) => compact_work_title(
                            summary.clone(),
                            SharedString::from(worked_for_label(secs)),
                            worked_fade_t,
                            shimmer_phase,
                            theme,
                        ),
                        None => rolled_summary.unwrap_or_else(|| {
                            tool_group_title(summary.clone(), shimmer_phase, theme)
                        }),
                    }),
            );

        if compact_shell {
            let view = cx.entity_id();

            if !reduce_motion
                && fold
                    .toggled_at
                    .is_some_and(|at| at.elapsed() < TOOL_FOLD.total())
            {
                motion_active = true;
            }
            return div()
                .relative()
                .flex()
                .flex_col()
                .font_family(theme.font_sans_fixed.clone())
                .child(header)
                .when(motion_active || animate_worked, |group| {
                    group.child(
                        canvas(
                            |_, _, _| (),
                            move |_, _, window, _| {
                                window.on_next_frame(move |_, cx| cx.notify(view));
                            },
                        )
                        .absolute()
                        .inset_0(),
                    )
                })
                .into_any_element();
        }

        let chips = div()
            .pt(px(CHIPS_TOP_PAD))
            .flex()
            .flex_col()
            .gap(px(CHIP_GAP))
            .children(tools.iter().enumerate().map(|(ix, tool)| {
                let reveal = reveal_progress[ix];
                let connector_reveal = connector_progress[ix];
                let content_reveal = tool_connector_parts(connector_reveal, ix > 0).1;
                let continuation_reveal =
                    tool_connector_continuation(connector_progress.get(ix + 1).copied());
                let row_height = row_heights[ix];

                if let Some(doc_id) = tool.subagent_ref.clone().filter(|_| is_spawn_link(tool)) {
                    let chat_id = self.chat_id.clone().unwrap_or_default();
                    let title = subagent_tab_title(&tool.call);
                    let frozen = matches!(
                        tool.subagent_status,
                        Some(SubagentStatus::Done) | Some(SubagentStatus::Failed)
                    );
                    return subagent_chip(
                        tool,
                        SharedString::from(format!("{row_id}#s{ix}")),
                        cx.listener(move |_, _, _, cx| {
                            cx.emit(TranscriptEvent::OpenSubagent {
                                chat_id: chat_id.clone(),
                                doc_id: doc_id.to_string(),
                                title: title.to_string(),
                                frozen,
                            });
                        }),
                        collapses,
                        theme,
                        cx.entity_id(),
                        cx,
                    );
                }
                let detail = details[ix].clone();
                let invocation = invocations[ix].clone();
                if detail.is_none() && invocation.is_none() && !chip_has_images(tool) {
                    return reveal_tool_row(
                        tool_chip(
                            tool,
                            collapses,
                            ix > 0,
                            ix + 1 < tools.len(),
                            content_reveal,
                            connector_reveal,
                            continuation_reveal,
                            file_opener.as_ref(),
                            theme,
                            cx.entity_id(),
                            cx,
                        ),
                        row_height,
                        reveal,
                    );
                }
                let open = detail_opens[ix];
                let dfold = detail_folds[ix];
                let key = SharedString::from(format!("{row_id}#d{ix}"));

                let animating = dfold.epoch > 0
                    && dfold
                        .toggled_at
                        .is_some_and(|at| at.elapsed() < FOLD_TWEEN_WINDOW);
                let toggle_key = key.clone();
                let mut card = div()
                    .my(px((base_row_height - CHIP_CARD_HEIGHT) / 2.0))
                    .when(collapses, |el| el.ml(px(ACTIVITY_TEXT_GAP)))
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .when(!collapses, |card| {
                        card.rounded(px(9.0))
                            .border_1()
                            .border_color(crate::theme::hairline(0.07))
                            .bg(crate::theme::ink(0.03))
                    })
                    .child(
                        div()
                            .id(key.clone())
                            .h(px(if collapses {
                                CHIP_CARD_HEIGHT
                            } else {
                                CHIP_HEADER_HEIGHT
                            }))
                            .flex_none()
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                let entry =
                                    this.tool_details.entry(toggle_key.clone()).or_default();
                                let currently_open = entry.open.unwrap_or(open);
                                entry.from = row_height - base_row_height + CHIP_CARD_HEIGHT;
                                entry.open = Some(!currently_open);
                                entry.epoch += 1;
                                entry.toggled_at = Some(Instant::now());
                                cx.notify();
                            }))
                            .child(chip_header(
                                tool,
                                open,
                                file_opener.as_ref(),
                                theme,
                                cx.entity_id(),
                                cx,
                            )),
                    );

                if open || animating {
                    let mut panel = div()
                        .flex_none()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .overflow_hidden();
                    if let Some(invocation) = invocation.as_deref() {
                        panel = panel
                            .child(
                                div()
                                    .h(px(DETAIL_SEPARATOR))
                                    .flex_none()
                                    .when(!collapses, |line| line.bg(crate::theme::hairline(0.06))),
                            )
                            .child(detail_body(invocation, None, &format!("{key}-call"), theme));
                    }
                    if let Some(images) = chip_images[ix].clone() {
                        panel = panel.child(
                            self.render_tool_image_strip(&key, images, collapses, theme, cx),
                        );
                    }
                    if let Some(detail) = detail.as_deref() {
                        panel = panel
                            .child(
                                div()
                                    .h(px(DETAIL_SEPARATOR))
                                    .flex_none()
                                    .when(!collapses, |line| line.bg(crate::theme::hairline(0.06))),
                            )
                            .child(detail_body(
                                detail,
                                detail_highlights[ix].clone(),
                                &format!("{key}-out"),
                                theme,
                            ));
                    }
                    card = card.child(panel);
                }
                let card = card.h(px(row_height - base_row_height + CHIP_CARD_HEIGHT));
                let card = div().min_w_0().flex_1().child(card);
                let row = div()
                    .w_full()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .when(collapses, |row| {
                        row.child(activity_rail(
                            tool,
                            ix > 0,
                            ix + 1 < tools.len(),
                            connector_reveal,
                            continuation_reveal,
                            base_row_height,
                            theme,
                        ))
                    })
                    .child(card.when(collapses && content_reveal < 1.0, |card| {
                        card.relative()
                            .top(px(4.0 * (1.0 - content_reveal)))
                            .opacity(content_reveal)
                    }))
                    .into_any_element();
                reveal_tool_row(row, row_height, reveal)
            }));

        let chips = chips.into_any_element();

        let body_height = if !reduce_motion {
            fold.toggled_at
                .map(|at| {
                    let t = TOOL_FOLD.curve.eval(
                        now.saturating_duration_since(at).as_secs_f32()
                            / TOOL_FOLD.total().as_secs_f32(),
                    );
                    if t < 1.0 {
                        motion_active = true;
                    }
                    motion::lerp(fold.from, target, t)
                })
                .unwrap_or(target)
        } else {
            target
        };
        if let Some(reveal) = self.tool_group_reveals.get_mut(row_id) {
            reveal.rendered_height = body_height;
        }
        let body: AnyElement = if !collapses {
            chips.into_any_element()
        } else {
            div()
                .overflow_hidden()
                .h(px(body_height))
                .child(chips)
                .into_any_element()
        };

        let view = cx.entity_id();
        div()
            .relative()
            .flex()
            .flex_col()
            .font_family(theme.font_sans_fixed.clone())
            .when(collapses, |el| {
                el.child(reveal_tool_row(
                    header.into_any_element(),
                    TOOL_GROUP_HEADER_HEIGHT,
                    header_reveal,
                ))
            })
            .child(body)
            .when(motion_active || animate_worked, |group| {
                group.child(
                    canvas(
                        |_, _, _| (),
                        move |_, _, window, _| {
                            window.on_next_frame(move |_, cx| cx.notify(view));
                        },
                    )
                    .absolute()
                    .inset_0(),
                )
            })
            .into_any_element()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AgentSender {
    pub chat_id: SharedString,
    pub title: SharedString,
}

pub(crate) struct ChatIdentity {
    pub title: SharedString,
    pub mark: (&'static str, Option<gpui::Hsla>),

    pub known: bool,
}

pub(crate) fn chat_identity(
    state: &AppState,
    chat_id: Option<&str>,
    fallback: &str,
) -> ChatIdentity {
    let chat = chat_id.and_then(|id| state.chats.iter().find(|chat| chat.id == id));
    let title: SharedString = chat
        .and_then(|chat| chat.title.as_deref())
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .map_or_else(
            || {
                if chat.is_some() {
                    chat_id
                        .unwrap_or_default()
                        .chars()
                        .take(8)
                        .collect::<String>()
                        .into()
                } else {
                    single_line(fallback).into()
                }
            },
            |title| single_line(title).into(),
        );
    ChatIdentity {
        title,
        mark: chat
            .and_then(|chat| chat.config.as_ref())
            .map(|config| crate::pickers::harness_brand_icon(config.harness))
            .unwrap_or((crate::icons::CHAT_ROUND_LINE, None)),
        known: chat.is_some(),
    }
}

pub(crate) fn agent_message_sender(text: &str) -> Option<(AgentSender, &str)> {
    let (sender, body) = space_proto::agent_messages::agent_message_sender(text)?;
    Some((
        AgentSender {
            chat_id: sender.chat_id.into(),
            title: sender.title.into(),
        },
        body,
    ))
}

#[derive(Clone)]
pub struct UserMarkdown {
    pub full: Arc<BlockTree>,
    pub folded: Option<Arc<BlockTree>>,
}

fn folded_markdown(tree: &BlockTree, lines: usize) -> Option<BlockTree> {
    fn take(block: &Block, budget: &mut usize) -> Option<Block> {
        if *budget == 0 {
            return None;
        }
        let spend =
            |budget: &mut usize, lines: usize| *budget = budget.saturating_sub(lines.max(1));
        let runs_lines = |runs: &[InlineRun]| {
            1 + runs
                .iter()
                .map(|r| r.text.matches('\n').count())
                .sum::<usize>()
        };
        Some(match block {
            Block::Paragraph { runs } | Block::Heading { runs, .. } => {
                spend(budget, runs_lines(runs));
                block.clone()
            }
            Block::CodeBlock { language, code } => {
                spend(budget, 1);
                let kept: Vec<&str> = code.lines().take((*budget).max(1)).collect();
                spend(budget, kept.len());
                Block::CodeBlock {
                    language: language.clone(),
                    code: kept.join("\n"),
                }
            }
            Block::Table {
                header,
                rows,
                align,
            } => {
                spend(budget, 1);
                let kept = rows.len().min((*budget).max(1));
                spend(budget, kept);
                Block::Table {
                    header: header.clone(),
                    rows: rows[..kept].to_vec(),
                    align: align.clone(),
                }
            }
            Block::BlockQuote { children } => Block::BlockQuote {
                children: children
                    .iter()
                    .map_while(|child| take(child, budget))
                    .collect(),
            },
            Block::List {
                ordered_start,
                items,
            } => Block::List {
                ordered_start: *ordered_start,
                items: items
                    .iter()
                    .map_while(|item| {
                        let kept: Vec<Block> =
                            item.iter().map_while(|child| take(child, budget)).collect();
                        (!kept.is_empty()).then_some(kept)
                    })
                    .collect(),
            },
            Block::Math { .. } => {
                spend(budget, 2);
                block.clone()
            }
            Block::Rule => {
                spend(budget, 1);
                block.clone()
            }
        })
    }
    let mut budget = lines;
    let blocks: Vec<Arc<crate::markdown::parser::TopBlock>> = tree
        .blocks
        .iter()
        .map_while(|top| {
            let block = take(&top.block, &mut budget)?;
            Some(Arc::new(crate::markdown::parser::TopBlock {
                range: top.range.clone(),
                block,
            }))
        })
        .collect();

    let whole = blocks.len() == tree.blocks.len()
        && blocks
            .iter()
            .zip(&tree.blocks)
            .all(|(part, top)| part.block == top.block);
    (!whole).then_some(BlockTree { blocks })
}

fn user_markdown_key(row_id: &str) -> SharedString {
    format!("{row_id}:u").into()
}

fn plain_markdown(tree: &BlockTree) -> bool {
    tree.blocks.iter().all(|top| match &top.block {
        Block::Paragraph { runs } => runs.iter().all(|run| run.style == InlineStyle::default()),
        _ => false,
    })
}

fn user_bubble_runs(
    text: &str,
    mentions: &[crate::composer::SentMentionSpan],
    theme: &Theme,
) -> Vec<TextRun> {
    let body_run = |len: usize| TextRun {
        len,
        font: gpui::font(theme.font_sans.clone()),
        color: theme.text,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let mut runs = Vec::with_capacity(mentions.len() * 2 + 1);
    let mut at = 0;
    for span in mentions.iter() {
        if at < span.range.start {
            runs.push(body_run(span.range.start - at));
        }

        let [lead, trail] = crate::composer::chip_pad_ranges(&span.range);
        for (len, pad) in [
            (lead.len(), true),
            (trail.start - lead.end, false),
            (trail.len(), true),
        ] {
            if len > 0 {
                let mut run = body_run(len);
                if pad {
                    run.font.family = crate::composer::CHIP_PAD_FAMILY.into();
                }
                runs.push(run);
            }
        }
        at = span.range.end;
    }
    if at < text.len() {
        runs.push(body_run(text.len() - at));
    }
    runs
}

fn user_bubble_text(
    row_id: &SharedString,
    text: SharedString,
    mentions: Arc<Vec<crate::composer::SentMentionSpan>>,
    theme: &Theme,
    measured_h: Rc<Cell<f32>>,
    entity_id: gpui::EntityId,
    overlays: Vec<ChipOverlay>,
    open_image: Rc<dyn Fn(&SharedString, &mut Window, &mut gpui::App)>,
) -> AnyElement {
    let runs = user_bubble_runs(&text, &mentions, theme);
    let styled = StyledText::new(text.clone()).with_runs(runs);
    let layout = styled.layout().clone();
    let chip_layout = layout.clone();

    let chip_icons: Vec<Option<crate::composer::ChipIcon>> = mentions
        .iter()
        .map(|span| {
            (!overlays
                .iter()
                .any(|overlay| overlay.status.is_some() && overlay.range == span.range))
            .then(|| crate::composer::chip_icon(span.kind, &span.path, theme.appearance))
        })
        .collect();
    let sel_key: std::sync::Arc<str> = format!("{row_id}:u").into();
    let sel_theme = theme.clone();
    let underlay = canvas(
        |bounds, window, _| window.insert_hitbox(bounds, gpui::HitboxBehavior::Normal),
        move |_, hitbox, window, cx| {
            for (span, icon) in mentions.iter().zip(&chip_icons) {
                let label = crate::composer::chip_pad_ranges(&span.range)[0].end;
                for (row, rect) in render::range_rects(&layout, &span.range, 0.0, 2.0)
                    .into_iter()
                    .enumerate()
                {
                    let row_top = rect.origin.y - px(2.0);
                    let offset = crate::composer::text_chip_label_offset(
                        &layout,
                        label,
                        row_top,
                        px(2.0),
                        window,
                    );
                    let rect = Bounds::new(rect.origin + point(px(0.0), offset), rect.size);
                    let icon = icon.as_ref().filter(|_| row == 0);
                    crate::composer::paint_chip(window, rect, icon, &sel_theme, cx);
                }
            }
            render::paint_text_selection(window, hitbox, &sel_key, &text, &layout, &sel_theme);

            let line_count: usize = layout
                .line_layouts()
                .iter()
                .map(|line| line.wrap_boundaries.len() + 1)
                .sum();
            let next_h = (line_count.max(1) as f32) * f32::from(layout.line_height());
            if (measured_h.get() - next_h).abs() > 0.5 {
                measured_h.set(next_h);

                cx.notify(entity_id);
            }
        },
    )
    .absolute()
    .size_full();

    let text = render::selectable_text_wrap()
        .child(underlay)
        .child(styled)
        .into_any_element();
    if overlays.is_empty() {
        return text;
    }
    ChipOverlays {
        id: format!("{row_id}-chip-overlays").into(),
        child: text,
        layout: chip_layout,
        overlays,
        open: open_image,
        well: crate::file_icons::well_bg(theme),
    }
    .into_any_element()
}

const CHIP_STATUS_SIZE: f32 = 14.0;

struct ChipOverlay {
    range: Range<usize>,
    open: Option<SharedString>,
    status: Option<AnyElement>,
}

struct ChipOverlays {
    id: SharedString,
    child: AnyElement,
    layout: gpui::TextLayout,
    overlays: Vec<ChipOverlay>,
    open: Rc<dyn Fn(&SharedString, &mut Window, &mut gpui::App)>,
    well: gpui::Hsla,
}

impl IntoElement for ChipOverlays {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl gpui::Element for ChipOverlays {
    type RequestLayoutState = ();
    type PrepaintState = Vec<AnyElement>;

    fn id(&self) -> Option<gpui::ElementId> {
        Some(self.id.clone().into())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> (gpui::LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> Vec<AnyElement> {
        self.child.prepaint(window, cx);
        let mut targets = Vec::new();
        for (index, overlay) in self.overlays.iter_mut().enumerate() {
            let rects = render::range_rects(&self.layout, &overlay.range, 0.0, 2.0);
            if let (Some(status), Some(first)) = (overlay.status.take(), rects.first()) {
                let side = first.size.height - px(2.0);
                let mut well = div()
                    .size(side)
                    .rounded(px(4.0))
                    .bg(self.well)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(status)
                    .into_any_element();
                well.prepaint_as_root(
                    first.origin + point(px(1.0), px(1.0)),
                    size(side, side).map(gpui::AvailableSpace::Definite),
                    window,
                    cx,
                );
                targets.push(well);
            }
            let Some(path) = overlay.open.clone() else {
                continue;
            };
            for (part, rect) in rects.into_iter().enumerate() {
                let open = self.open.clone();
                let path = path.clone();
                let mut target = div()
                    .id(SharedString::from(format!("{}-{index}-{part}", self.id)))
                    .w(rect.size.width)
                    .h(rect.size.height)
                    .cursor_pointer()
                    .role(gpui::Role::Button)
                    .aria_label(format!(
                        "Preview {}",
                        crate::attachments::attachment_display_name(
                            path.rsplit(['/', '\\']).next().unwrap_or(&path),
                        )
                    ))
                    .on_click(move |event, window, cx| {
                        if event.click_count() == 1
                            && crate::markdown::selection::selected_text().is_none()
                        {
                            open(&path, window, cx);
                        }
                    })
                    .into_any_element();
                target.prepaint_as_root(
                    rect.origin,
                    rect.size.map(gpui::AvailableSpace::Definite),
                    window,
                    cx,
                );
                targets.push(target);
            }
        }
        targets
    }

    fn paint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        targets: &mut Vec<AnyElement>,
        window: &mut Window,
        cx: &mut gpui::App,
    ) {
        self.child.paint(window, cx);
        for target in targets {
            target.paint(window, cx);
        }
    }
}

fn user_file_pill(name: &str, theme: &Theme) -> AnyElement {
    let name = crate::attachments::attachment_display_name(name);
    div()
        .h(px(28.0))
        .max_w(px(260.0))
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(6.0))
        .rounded(px(7.0))
        .bg(theme.ink(0.06))
        .pl(px(2.0))
        .pr(px(10.0))
        .text_size(px(13.0))
        .text_color(theme.text.opacity(0.85))
        .child(
            div()
                .size(px(24.0))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(5.0))
                .bg(crate::file_icons::well_bg(theme))
                .child(
                    crate::file_icons::icon(
                        crate::file_icons::FileIconIdentity::file(name),
                        theme.appearance,
                    )
                    .size(px(16.0)),
                ),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .child(SharedString::from(name.to_owned())),
        )
        .into_any_element()
}

fn error_chip(
    message: SharedString,
    problem: Option<space_proto::run_errors::ProviderProblem>,
    sign_in: Option<impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static>,
    theme: &Theme,
) -> AnyElement {
    use space_proto::run_errors::ProviderProblem;
    let label = match problem {
        Some(ProviderProblem::SignedOut) => "Signed out",
        Some(ProviderProblem::LimitReached) => "Limit reached",
        None => "Error",
    };
    let button = sign_in.map(|on_click| {
        let danger = theme.danger;
        div()
            .id("error-sign-in")
            .flex_none()
            .px(px(10.0))
            .py(px(4.0))
            .rounded(px(6.0))
            .flex()
            .items_center()
            .bg(danger.opacity(0.14))
            .text_color(theme.danger_muted)
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_size(crate::typography::ui_rems(12.0))
            .cursor_pointer()
            .hover(move |s| s.bg(danger.opacity(0.22)))
            .on_click(on_click)
            .child(problem.map_or("Log in", ProviderProblem::action_label))
    });
    div()
        .py(px(4.0))
        .w_full()
        .child(
            notice_chip_with_action(
                theme,
                false,
                label,
                message,
                Tile,
                button.map(IntoElement::into_any_element),
            )
            .overflow_hidden()
            .w_full(),
        )
        .into_any_element()
}

fn fork_marker(source_title: SharedString, theme: &Theme) -> AnyElement {
    let rule = || div().flex_1().min_w_0().h(px(1.0)).bg(theme.border_strong);
    div()
        .py(px(14.0))
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(
            div()
                .w_full()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(rule())
                .child(
                    div()
                        .flex_none()
                        .text_size(crate::typography::ui_rems(12.0))
                        .text_color(theme.text_muted.opacity(0.7))
                        .child("Forked from"),
                )
                .child(rule()),
        )
        .child(
            div().w_full().min_w_0().flex().justify_center().child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(crate::typography::ui_rems(13.0))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(theme.text_muted)
                    .child(source_title),
            ),
        )
        .into_any_element()
}

pub(crate) fn caption_label(
    name: SharedString,
    mark: Option<(&'static str, Option<gpui::Hsla>)>,
    color: gpui::Hsla,
) -> gpui::Div {
    div()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(5.0))
        .when_some(mark, |el, (path, tint)| {
            el.child(
                crate::icons::icon(path)
                    .size(px(14.0))
                    .flex_none()
                    .text_color(tint.unwrap_or(color)),
            )
        })
        .child(
            div()
                .min_w_0()
                .truncate()
                .font_weight(gpui::FontWeight::MEDIUM)
                .child(name),
        )
}

fn user_caption(theme: &Theme) -> gpui::Div {
    div()
        .min_w_0()
        .max_w_full()
        .overflow_hidden()
        .flex()
        .items_center()
        .gap(px(6.0))
        .text_size(crate::typography::ui_rems(13.0))
        .text_color(theme.text_muted)
}

fn switch_marker(
    from: SharedString,
    to: SharedString,
    from_harness: Option<HarnessId>,
    to_harness: Option<HarnessId>,
    theme: &Theme,
) -> AnyElement {
    let mark = |harness: Option<HarnessId>| harness.map(crate::pickers::harness_brand_icon);
    div()
        .w_full()
        .min_w_0()
        .flex()
        .justify_end()
        .child(
            user_caption(theme)
                .child(caption_label(from, mark(from_harness), theme.text_muted))
                .child(
                    crate::icons::icon(crate::icons::ARROW_RIGHT)
                        .size(px(12.0))
                        .flex_none()
                        .text_color(theme.text_muted.opacity(0.7)),
                )
                .child(caption_label(to, mark(to_harness), theme.text_muted)),
        )
        .into_any_element()
}

fn input_chip(header: SharedString, outcome: &InputOutcome, theme: &Theme) -> AnyElement {
    let answer_line = |label: SharedString, answer: SharedString, quiet: bool| {
        div()
            .min_w_0()
            .flex_1()
            .flex()
            .items_center()
            .gap(px(6.0))
            .overflow_hidden()
            .child(
                div()
                    .flex_none()
                    .max_w(gpui::relative(0.5))
                    .truncate()
                    .text_color(theme.text_muted)
                    .child(label),
            )
            .child(
                crate::icons::icon(crate::icons::ARROW_RIGHT)
                    .size(px(11.0))
                    .flex_none()
                    .text_color(theme.text_muted.opacity(0.7)),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_color(if quiet {
                        theme.text_muted.opacity(0.7)
                    } else {
                        theme.text.opacity(0.9)
                    })
                    .child(answer),
            )
            .into_any_element()
    };
    let plain = |value: SharedString| {
        div()
            .min_w_0()
            .flex_1()
            .truncate()
            .text_color(theme.text.opacity(0.9))
            .child(value)
            .into_any_element()
    };
    let lines: &[AnswerLine] = match outcome {
        InputOutcome::Answered(lines) if lines.len() > 1 => lines,
        _ => &[],
    };
    let label: SharedString = if lines.is_empty() {
        "Question".into()
    } else {
        format!("{} questions", lines.len()).into()
    };
    let value = match outcome {
        InputOutcome::Pending => Some(plain("Awaiting your answer…".into())),
        InputOutcome::Unrecorded => Some(plain(header)),
        InputOutcome::Closed(line) => Some(answer_line(
            line.label.clone().into(),
            line.answer.clone().into(),
            line.skipped,
        )),
        InputOutcome::Answered(answered) => match answered.as_slice() {
            [line] => Some(answer_line(
                line.label.clone().into(),
                line.answer.clone().into(),
                line.skipped,
            )),
            _ => None,
        },
    };
    div()
        .py(px(4.0))
        .w_full()
        .child(
            div()
                .w_full()
                .flex()
                .flex_col()
                .overflow_hidden()
                .rounded(px(10.0))
                .border_1()
                .border_color(crate::theme::hairline(0.08))
                .bg(crate::theme::ink(0.045))
                .px(px(8.0))
                .text_size(px(12.0))
                .child(
                    div()
                        .h(px(34.0))
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .overflow_hidden()
                        .child(
                            div()
                                .flex_none()
                                .size(px(20.0))
                                .rounded(px(6.0))
                                .bg(crate::theme::ink(0.09))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    crate::icons::icon(crate::icons::CHAT_ROUND_LINE)
                                        .size(px(12.0))
                                        .text_color(theme.text_muted),
                                ),
                        )
                        .child(
                            div()
                                .flex_none()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(theme.text_muted)
                                .child(label),
                        )
                        .children(value),
                )
                .when(!lines.is_empty(), |card| {
                    card.pb(px(6.0)).children(lines.iter().map(|line| {
                        div()
                            .h(px(22.0))
                            .w_full()
                            .pl(px(28.0))
                            .flex()
                            .items_center()
                            .child(answer_line(
                                line.label.clone().into(),
                                line.answer.clone().into(),
                                line.skipped,
                            ))
                    }))
                }),
        )
        .into_any_element()
}

fn tool_icon_path(call: &ToolCall) -> &'static str {
    match call {
        ToolCall::Exec { .. } => crate::icons::TERMINAL,
        ToolCall::ReadFile { .. } | ToolCall::ApplyPatch { .. } => crate::icons::DOCUMENT,
        ToolCall::WriteFile { .. } => crate::icons::DOCUMENT_ADD,
        ToolCall::EditFile { .. } => crate::icons::PEN,
        ToolCall::Search { .. } => crate::icons::MAGNIFER,
        ToolCall::Glob { .. } => crate::icons::FOLDER_WITH_FILES,
        ToolCall::WebFetch { .. } | ToolCall::WebSearch { .. } => crate::icons::GLOBAL,
        ToolCall::Todo { .. } => crate::icons::CHECKLIST,
        call if is_agent_call(call) => crate::icons::BOT,
        ToolCall::Unknown { name, .. } if name == "Wait for agents" => crate::icons::BOT,
        ToolCall::Mcp { .. } | ToolCall::Unknown { .. } => crate::icons::WIDGET,
    }
}

fn file_badge_name(path: &str) -> &str {
    path.rsplit(['/', '\\'])
        .find(|component| !component.is_empty())
        .unwrap_or(path)
}

fn detail_body(
    detail: &ToolDetail,
    diff_highlights: Option<Arc<crate::changes::DiffHighlights>>,
    selection_key: &str,
    theme: &Theme,
) -> AnyElement {
    let body = div().w_full().min_w_0().flex().flex_col().overflow_hidden();

    let selectable = |line_ix: usize, text: SharedString, runs: Vec<TextRun>| {
        div()
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .child(render::selectable_text_element(
                format!("{selection_key}-{line_ix}").into(),
                text,
                runs,
                theme.selection,
            ))
    };
    let plain = |text: &SharedString, color: gpui::Hsla| {
        vec![TextRun {
            len: text.len(),
            font: gpui::font(theme.font_mono.clone()),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        }]
    };
    match detail {
        ToolDetail::Diff { file, .. } => body
            .child(crate::changes::render_file_body_with_syntax(
                file,
                diff_highlights,
                theme,
            ))
            .into_any_element(),
        ToolDetail::Stats { stats } => body
            .py(px(6.0))
            .font_family(theme.font_mono.clone())
            .text_size(px(TOOL_TEXT_SIZE))
            .children(stats.iter().enumerate().map(|(stat_ix, stat)| {
                let path = SharedString::from(stat.path.clone());
                let runs = plain(&path, theme.text_faint);
                div()
                    .h(px(OUTPUT_LINE_HEIGHT))
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        crate::file_icons::icon(
                            crate::file_icons::FileIconIdentity::file(&stat.path),
                            theme.appearance,
                        )
                        .size(px(14.0))
                        .flex_none(),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .child(selectable(stat_ix, path, runs)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(theme.success)
                            .child(SharedString::from(format!("+{}", stat.additions))),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(theme.danger)
                            .child(SharedString::from(format!("−{}", stat.deletions))),
                    )
            }))
            .into_any_element(),
        ToolDetail::Output {
            lines,
            truncated_by,
        } => body
            .py(px(6.0))
            .font_family(theme.font_mono.clone())
            .text_size(px(TOOL_TEXT_SIZE))
            .children(lines.iter().enumerate().map(|(line_ix, line)| {
                let row = div()
                    .h(px(OUTPUT_LINE_HEIGHT))
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .text_color(theme.text_faint);
                if line.is_empty() {
                    return row;
                }
                row.child(selectable(
                    line_ix,
                    line.clone(),
                    plain(line, theme.text_faint),
                ))
            }))
            .when(*truncated_by > 0, |block| {
                block.child(more_lines_row(*truncated_by, theme))
            })
            .into_any_element(),
        ToolDetail::Thought {
            lines,
            truncated_by,
        } => body
            .py(px(6.0))
            .text_size(px(TOOL_TEXT_SIZE))
            .children(lines.iter().enumerate().map(|(line_ix, line)| {
                let row = div()
                    .h(px(OUTPUT_LINE_HEIGHT))
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_center();
                let Some((text, runs)) = thought_line_text(line, theme) else {
                    return row;
                };
                row.child(selectable(line_ix, text, runs))
            }))
            .when(*truncated_by > 0, |block| {
                block.child(more_lines_row(*truncated_by, theme))
            })
            .into_any_element(),
    }
}

fn more_lines_row(truncated_by: usize, theme: &Theme) -> gpui::Div {
    div()
        .h(px(OUTPUT_LINE_HEIGHT))
        .flex()
        .items_center()
        .text_size(px(TOOL_TEXT_SIZE))
        .text_color(theme.text_faint)
        .child(SharedString::from(format!("… {truncated_by} more lines")))
}

fn thought_line_text(line: &[InlineRun], theme: &Theme) -> Option<(SharedString, Vec<TextRun>)> {
    let mut text = String::new();
    let mut runs: Vec<TextRun> = Vec::new();
    for run in line {
        if run.text.is_empty() {
            continue;
        }
        let mut f = if run.style.code {
            gpui::font(theme.font_mono.clone())
        } else {
            gpui::font(theme.font_sans_fixed.clone())
        };
        if run.style.bold {
            f.weight = gpui::FontWeight::SEMIBOLD;
        }
        if run.style.italic {
            f.style = gpui::FontStyle::Italic;
        }
        runs.push(TextRun {
            len: run.text.len(),
            font: f,
            color: theme.text_faint,
            background_color: None,
            underline: run.style.link.is_some().then_some(gpui::UnderlineStyle {
                color: Some(theme.text_faint),
                thickness: px(1.0),
                wavy: false,
            }),
            strikethrough: run.style.strikethrough.then_some(gpui::StrikethroughStyle {
                thickness: px(1.0),
                color: Some(theme.text_faint),
            }),
        });
        text.push_str(&run.text);
    }
    if text.trim().is_empty() {
        return None;
    }
    Some((text.into(), runs))
}

fn note_chip_detail(tool: &ToolItem) -> String {
    let Some(ToolDetail::Thought { lines, .. }) = tool.detail.as_deref() else {
        return String::new();
    };
    for line in lines {
        let text: String = line.iter().map(|run| run.text.as_str()).collect();
        let text = single_line(text.trim());
        if !text.is_empty() {
            return text;
        }
    }
    String::new()
}

enum ChipTrail {
    Chevron { open: bool },

    OpenArrow,
}

#[derive(Clone)]
struct ToolFileOpener {
    link: render::LinkUi,
}

impl ToolFileOpener {
    fn opens(&self, path: &str) -> bool {
        self.link.file_link(path).is_some()
    }

    fn open(&self, path: &str, window: &mut Window, cx: &mut gpui::App) {
        render::activate_link(
            render::LinkTarget::new(file_badge_name(path), path),
            render::LinkAction::Primary,
            Some(&self.link),
            window,
            cx,
        );
    }
}

fn chip_header_row(
    tool: &ToolItem,
    trail: Option<ChipTrail>,
    file_opener: Option<&ToolFileOpener>,
    theme: &Theme,
    view: gpui::EntityId,
    cx: &mut gpui::App,
) -> gpui::Div {
    let (label, detail) = match tool.kind {
        ToolItemKind::Thought => ("Thought process", String::new()),
        ToolItemKind::Note => ("Wrote", note_chip_detail(tool)),
        ToolItemKind::Call => tool_chip_content(&tool.call),
    };
    let activity = !is_agent_tool(tool);
    let file_path = match &tool.call {
        ToolCall::ReadFile { path }
        | ToolCall::WriteFile { path, .. }
        | ToolCall::EditFile { path, .. }
        | ToolCall::ApplyPatch { path: Some(path) } => Some(path.as_str()),
        _ => None,
    };
    let open_file = file_path
        .zip(file_opener)
        .filter(|(path, opener)| opener.opens(path))
        .map(|(path, opener)| (path.to_owned(), opener.clone()));
    let running = tool.subagent_ref.is_some()
        && matches!(tool.subagent_status, Some(SubagentStatus::Running));
    let failed = tool.is_error
        || (tool.subagent_ref.is_some()
            && matches!(tool.subagent_status, Some(SubagentStatus::Failed)));

    let hover_text = activity && trail.is_some() && !failed;
    let tint = if failed {
        theme.danger
    } else {
        theme.text_muted
    };
    div()
        .group("tool-header")
        .h(px(if activity {
            CHIP_CARD_HEIGHT
        } else {
            CHIP_HEADER_HEIGHT
        }))
        .w_full()
        .min_w_0()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .px(px(if activity { 0.0 } else { 8.0 }))
        .text_size(px(TOOL_LABEL_SIZE))
        .line_height(px(TOOL_LABEL_LINE_HEIGHT))
        .when(!activity, |row| {
            row.child(
                div()
                    .size(px(18.0))
                    .flex_none()
                    .rounded(px(5.0))
                    .bg(crate::theme::ink(0.08))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        crate::icons::icon(match tool.kind {
                            ToolItemKind::Thought => crate::icons::CHAT_ROUND_LINE,
                            ToolItemKind::Note => crate::icons::PEN,
                            ToolItemKind::Call => tool_icon_path(&tool.call),
                        })
                        .size(px(12.0))
                        .text_color(theme.text_muted),
                    ),
            )
        })
        .child(
            div()
                .flex_none()
                .h(px(TOOL_LABEL_LINE_HEIGHT))
                .flex()
                .items_center()
                .when(!activity, |label| {
                    label.font_weight(gpui::FontWeight::MEDIUM)
                })
                .text_color(tint)
                .child(SharedString::from(label))
                .map(|label| {
                    if hover_text {
                        label
                            .id("tool-label")
                            .group_hover("tool-header", |style| style.text_color(theme.text))
                            .into_any_element()
                    } else {
                        label.into_any_element()
                    }
                }),
        )
        .child(
            div()
                .when(!activity, |detail| detail.flex_1())
                .min_w_0()
                .h(px(if file_path.is_some() {
                    22.0
                } else {
                    TOOL_LABEL_LINE_HEIGHT
                }))
                .flex()
                .when(activity && detail.is_empty(), |detail| detail.hidden())
                .items_center()
                .truncate()
                .text_color(if failed {
                    theme.danger
                } else if activity {
                    theme.text_muted
                } else {
                    theme.text.opacity(0.85)
                })
                .child(if let Some(path) = file_path {
                    let badge = div()
                        .min_w_0()
                        .h(px(22.0))
                        .flex()
                        .items_center()
                        .overflow_hidden()
                        .gap(px(6.0))
                        .rounded(px(5.0))
                        .bg(theme.ink(0.06))
                        .pl(px(1.0))
                        .pr(px(6.0))
                        .text_color(if failed {
                            theme.danger
                        } else {
                            theme.text.opacity(0.85)
                        })
                        .child(
                            div()
                                .size(px(20.0))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(4.0))
                                .bg(crate::file_icons::well_bg(theme))
                                .child(
                                    crate::file_icons::icon(
                                        crate::file_icons::FileIconIdentity::file(path),
                                        theme.appearance,
                                    )
                                    .size(px(14.0)),
                                ),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .child(SharedString::from(file_badge_name(path).to_owned())),
                        )
                        .map(|badge| {
                            if !hover_text && open_file.is_none() {
                                return badge.into_any_element();
                            }
                            badge
                                .id("tool-file-badge")
                                .when(hover_text, |badge| {
                                    badge.group_hover("tool-header", |style| {
                                        style.text_color(theme.text)
                                    })
                                })
                                .when_some(open_file, |badge, (path, opener)| {
                                    badge
                                        .debug_selector(|| "tool-file-badge".into())
                                        .cursor_pointer()
                                        .hover(|style| {
                                            style.bg(theme.ink(0.1)).text_color(theme.text)
                                        })
                                        .on_click(move |_, window, cx| {
                                            cx.stop_propagation();
                                            opener.open(&path, window, cx);
                                        })
                                })
                                .into_any_element()
                        });
                    crate::frost::frosted(5.0, 16.0, badge).into_any_element()
                } else {
                    div()
                        .min_w_0()
                        .truncate()
                        .child(SharedString::from(detail))
                        .into_any_element()
                })
                .map(|detail| {
                    if hover_text {
                        detail
                            .id("tool-detail")
                            .group_hover("tool-header", |style| style.text_color(theme.text))
                            .into_any_element()
                    } else {
                        detail.into_any_element()
                    }
                }),
        )
        .when_some(tool.call.subagent_model(), |row, model| {
            row.child(
                div()
                    .flex_none()
                    .h(px(18.0))
                    .flex()
                    .items_center()
                    .text_size(px(11.0))
                    .text_color(theme.text_faint)
                    .child(SharedString::from(model.to_owned())),
            )
        })
        .when(running, |row| {
            row.child(div().flex_none().child(crate::loaders::mini_glyph_spinner(
                format!(
                    "subagent-chip-{}",
                    tool.subagent_ref.as_deref().unwrap_or_default()
                ),
                2.0,
                theme.glyph,
                view,
                cx,
            )))
        })
        .when_some(trail, |row, trail| {
            let tile = div()
                .size(px(18.0))
                .flex_none()
                .when(activity, |tile| {
                    tile.opacity(0.0)
                        .group_hover("tool-header", |style| style.opacity(1.0))
                })
                .when(!activity, |tile| {
                    tile.rounded(px(5.0)).bg(crate::theme::ink(0.06))
                })
                .flex()
                .items_center()
                .justify_center()
                .text_color(theme.text_muted.opacity(0.8));
            row.child(match trail {
                ChipTrail::Chevron { open } => tile.child(
                    crate::icons::icon(if open {
                        crate::icons::ALT_ARROW_DOWN
                    } else {
                        crate::icons::ALT_ARROW_RIGHT
                    })
                    .size(px(12.0))
                    .text_color(theme.text_faint)
                    .when(activity, |caret| {
                        caret.group_hover("tool-header", |style| {
                            style.text_color(if failed { theme.danger } else { theme.text })
                        })
                    }),
                ),
                ChipTrail::OpenArrow => tile.child(
                    crate::icons::icon(crate::icons::ARROW_UP_RIGHT)
                        .size(px(11.0))
                        .text_color(theme.text_muted.opacity(0.8)),
                ),
            })
        })
}

fn chip_header(
    tool: &ToolItem,
    open: bool,
    file_opener: Option<&ToolFileOpener>,
    theme: &Theme,
    view: gpui::EntityId,
    cx: &mut gpui::App,
) -> gpui::Div {
    chip_header_row(
        tool,
        Some(ChipTrail::Chevron { open }),
        file_opener,
        theme,
        view,
        cx,
    )
}

const SUBAGENT_TITLE_MAX: usize = 40;

fn title_line(text: &str, max: usize) -> Option<String> {
    let line = text.lines().find(|l| !l.trim().is_empty())?.trim();
    let mut out: String = line.chars().take(max).collect();
    if line.chars().count() > max {
        out.push('…');
    }
    Some(out)
}

fn strip_spawn_prefix(text: &str) -> &str {
    let t = text.trim();
    for prefix in ["agent", "task"] {
        if t.len() >= prefix.len()
            && t.is_char_boundary(prefix.len())
            && t[..prefix.len()].eq_ignore_ascii_case(prefix)
        {
            let rest = &t[prefix.len()..];
            if rest.is_empty() {
                return "";
            }
            if rest.starts_with(':') || rest.starts_with(char::is_whitespace) {
                return rest.trim_start_matches(':').trim();
            }
        }
    }
    t
}

pub(crate) fn subagent_tab_title(call: &ToolCall) -> SharedString {
    let (name, input) = match call {
        ToolCall::Unknown { name, input } => (name.as_str(), input.as_ref()),
        ToolCall::Mcp { tool, input, .. } => (tool.as_str(), input.as_ref()),
        _ => return "Subagent".into(),
    };
    let candidates = [
        Some(name),
        input.and_then(|i| i.get("description")?.as_str()),
        input.and_then(|i| i.get("prompt")?.as_str()),
    ];
    for text in candidates.into_iter().flatten() {
        if let Some(title) = title_line(strip_spawn_prefix(text), SUBAGENT_TITLE_MAX) {
            return title.into();
        }
    }
    "Subagent".into()
}

fn reveal_tool_row(row: AnyElement, height: f32, progress: f32) -> AnyElement {
    if progress >= 1.0 {
        return row;
    }
    div()
        .w_full()
        .h(px(height * progress))
        .flex_none()
        .overflow_hidden()
        .child(row)
        .into_any_element()
}

fn activity_rail(
    tool: &ToolItem,
    has_predecessor: bool,
    continues: bool,
    reveal: f32,
    continuation_reveal: f32,
    row_height: f32,
    theme: &Theme,
) -> gpui::Div {
    let color = theme.hairline(0.12);
    let tint = if tool.is_error {
        theme.danger
    } else {
        theme.text_muted
    };
    let (incoming_reveal, branch_reveal) = tool_connector_parts(reveal, has_predecessor);
    div()
        .relative()
        .w(px(ACTIVITY_GUTTER_WIDTH))
        .flex_none()
        .child(
            canvas(
                move |_, _, _| (),
                move |bounds, _, window, _| {
                    let x = bounds.origin.x + px(ACTIVITY_TRUNK_X);
                    let branch_y = bounds.origin.y + px(row_height / 2.0);
                    let bend_y = branch_y - px(ACTIVITY_BEND_RADIUS);

                    let mut tree = PathBuilder::fill().with_style(gpui::PathStyle::Fill(
                        gpui::FillOptions::default().with_fill_rule(gpui::FillRule::NonZero),
                    ));
                    if incoming_reveal > 0.0 {
                        let mut bottom = point(
                            x,
                            bounds.origin.y
                                + px((row_height / 2.0 - ACTIVITY_BEND_RADIUS) * incoming_reveal),
                        );
                        if incoming_reveal >= 1.0 && continues && continuation_reveal > 0.0 {
                            let continuation_height = (f32::from(bounds.size.height)
                                - (row_height / 2.0 - ACTIVITY_BEND_RADIUS))
                                .max(0.0);
                            bottom =
                                point(x, bend_y + px(continuation_height * continuation_reveal));
                        }
                        activity_ribbon(&mut tree, &[point(x, bounds.origin.y), bottom]);
                    }
                    if branch_reveal > 0.0 {
                        let points: Vec<_> = activity_branch_points(branch_reveal)
                            .into_iter()
                            .map(|p| point(x + px(p.x), bend_y + px(p.y)))
                            .collect();
                        activity_ribbon(&mut tree, &points);
                    }
                    if let Ok(path) = tree.build() {
                        window.paint_path(path, color);
                    }
                },
            )
            .absolute()
            .inset_0(),
        )
        .child(
            crate::icons::icon(match tool.kind {
                ToolItemKind::Thought => crate::icons::CHAT_ROUND_LINE,
                ToolItemKind::Note => crate::icons::PEN,
                ToolItemKind::Call => tool_icon_path(&tool.call),
            })
            .absolute()
            .left(px(ACTIVITY_ICON_LEFT))
            .top(px(row_height / 2.0 - ACTIVITY_ICON_SIZE / 2.0))
            .size(px(ACTIVITY_ICON_SIZE))
            .opacity(branch_reveal)
            .text_color(tint),
        )
}

fn activity_ribbon(path: &mut PathBuilder, points: &[Point<Pixels>]) {
    let mut left = Vec::with_capacity(points.len());
    let mut right = Vec::with_capacity(points.len());
    for (ix, p) in points.iter().enumerate() {
        let a = points[ix.saturating_sub(1)];
        let b = points[(ix + 1).min(points.len() - 1)];
        let dx = f32::from(b.x - a.x);
        let dy = f32::from(b.y - a.y);
        let length = dx.hypot(dy).max(0.0001);
        let normal = point(px(-dy / length * 0.5), px(dx / length * 0.5));
        left.push(*p + normal);
        right.push(*p - normal);
    }
    path.move_to(left[0]);
    for p in left.iter().skip(1).chain(right.iter().rev()) {
        path.line_to(*p);
    }
    path.close();
}

fn tool_chip(
    tool: &ToolItem,
    rail: bool,
    has_predecessor: bool,
    continues: bool,
    content_reveal: f32,
    connector_reveal: f32,
    continuation_reveal: f32,
    file_opener: Option<&ToolFileOpener>,
    theme: &Theme,
    view: gpui::EntityId,
    cx: &mut gpui::App,
) -> AnyElement {
    let row_height = if rail {
        TOOL_TREE_ROW_HEIGHT
    } else {
        CHIP_HEIGHT
    };
    div()
        .h(px(row_height))
        .w_full()
        .flex_none()
        .flex()
        .flex_row()
        .when(rail, |row| {
            row.child(activity_rail(
                tool,
                has_predecessor,
                continues,
                connector_reveal,
                continuation_reveal,
                row_height,
                theme,
            ))
        })
        .child(
            div()
                .when(rail, |el| el.ml(px(ACTIVITY_TEXT_GAP)))
                .my(px((row_height - CHIP_CARD_HEIGHT) / 2.0))
                .h(px(CHIP_CARD_HEIGHT))
                .min_w_0()
                .flex_1()
                .flex()
                .items_center()
                .overflow_hidden()
                .when(!rail, |card| {
                    card.rounded(px(9.0))
                        .border_1()
                        .border_color(crate::theme::hairline(0.07))
                        .bg(crate::theme::ink(0.03))
                })
                .when(rail && content_reveal < 1.0, |card| {
                    card.relative()
                        .top(px(4.0 * (1.0 - content_reveal)))
                        .opacity(content_reveal)
                })
                .child(chip_header_row(tool, None, file_opener, theme, view, cx)),
        )
        .into_any_element()
}

fn subagent_chip(
    tool: &ToolItem,
    id: SharedString,
    on_open: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
    rail: bool,
    theme: &Theme,
    view: gpui::EntityId,
    cx: &mut gpui::App,
) -> AnyElement {
    div()
        .h(px(CHIP_HEIGHT))
        .w_full()
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .when(rail, |row| {
            row.child(
                div()
                    .ml(px(12.0))
                    .h_full()
                    .w(px(1.0))
                    .flex_none()
                    .bg(crate::theme::ink(0.08)),
            )
        })
        .child(
            div()
                .debug_selector(|| id.to_string())
                .id(id)
                .when(rail, |el| el.ml(px(12.0)))
                .h(px(CHIP_CARD_HEIGHT))
                .min_w_0()
                .flex_1()
                .flex()
                .items_center()
                .overflow_hidden()
                .rounded(px(9.0))
                .border_1()
                .border_color(crate::theme::hairline(0.07))
                .bg(crate::theme::ink(0.03))
                .cursor_pointer()
                .hover(|s| s.bg(crate::theme::ink(0.05)))
                .on_click(on_open)
                .child(chip_header_row(
                    tool,
                    Some(ChipTrail::OpenArrow),
                    None,
                    theme,
                    view,
                    cx,
                )),
        )
        .into_any_element()
}

fn entry_fingerprint(entry: &SessionMessageEntry, pending: bool) -> u64 {
    let mut acc: Vec<u8> = Vec::with_capacity(entry.parts.len() * 8 + 16);
    acc.extend_from_slice(entry.id.as_bytes());
    acc.extend_from_slice(entry.device_id.as_bytes());
    acc.push(match entry.status {
        None => 0,
        Some(MessageStatus::Streaming) => 1,
        Some(MessageStatus::Complete) => 2,
        Some(MessageStatus::Aborted) => 3,
    });
    acc.push(pending as u8);
    acc.extend_from_slice(&entry.duration_ms.unwrap_or(0).to_le_bytes());
    for part in &entry.parts {
        acc.extend_from_slice(part.id().as_bytes());
        acc.extend_from_slice(&(part.byte_len() as u64).to_le_bytes());
        if let MessagePart::Tool {
            is_error,
            resolved,
            subagent_ref,
            subagent_status,
            subagent_tail,
            ..
        } = part
        {
            acc.push(*is_error as u8 | (*resolved as u8) << 1);

            acc.push(
                subagent_ref.is_some() as u8
                    | match subagent_status {
                        None => 0,
                        Some(SubagentStatus::Running) => 1 << 1,
                        Some(SubagentStatus::Done) => 2 << 1,
                        Some(SubagentStatus::Failed) => 3 << 1,
                    },
            );
            if let Some(tail) = subagent_tail {
                acc.extend_from_slice(tail.as_bytes());
            }
        }
        if let MessagePart::Image {
            path,
            name,
            mime_type,
            ..
        } = part
        {
            for field in [path, name, mime_type] {
                acc.extend_from_slice(field.as_bytes());
                acc.push(0);
            }
        }
        if let MessagePart::Visual { path, title, .. } = part {
            for field in [path, title] {
                acc.extend_from_slice(field.as_bytes());
                acc.push(0);
            }
        }
        if let MessagePart::Input {
            resolved, answers, ..
        } = part
        {
            acc.push(0x10 | *resolved as u8 | (answers.is_some() as u8) << 1);

            for answer in answers.iter().flatten() {
                for label in &answer.labels {
                    acc.extend_from_slice(label.as_bytes());
                    acc.push(0);
                }
                acc.push(1);
            }
        }
    }
    fnv1a(&acc)
}

impl Render for Transcript {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if record_view_frame("transcript") {
            tracing::warn!(
                distance = self.distance_from_bottom(),
                spring = self.spring_should_run(),
                velocity = self.spring.velocity,
                target_velocity = self.spring.target_vel,
                own_turn = self.own_turn.is_some(),
                veils = self.veils.len(),
                "transcript motion state"
            );
        }
        self.render_cache
            .borrow_mut()
            .retain_rows(&self.rendered_rows);
        self.rendered_rows.clear();
        let compact_mode = crate::settings::transcript_compact_mode(cx);
        if self.compact_mode != compact_mode {
            self.compact_mode = compact_mode;

            self.last_source = None;
            self.sync(cx);
        }
        let code_fences_generation = crate::settings::code_fences_generation(cx);
        if self.code_fences_generation != code_fences_generation {
            self.code_fences_generation = code_fences_generation;

            for runtime in self.code_fences.values() {
                runtime.scroll.set_offset(Point::default());
            }

            self.list.remeasure();
            if self.pinned {
                self.wake_spring();
            }
            if self.own_turn.is_some() {
                self.own_turn_kick = true;
            }
        }
        let math_generation = crate::settings::math_generation(cx);
        if self.math_generation != math_generation {
            self.math_generation = math_generation;

            self.list.remeasure();
            if self.pinned {
                self.wake_spring();
            }
            if self.own_turn.is_some() {
                self.own_turn_kick = true;
            }
        }
        let content_width = crate::settings::transcript_width(cx);
        if self.content_width != content_width {
            self.content_width = content_width;

            self.list.remeasure();
            if self.pinned {
                self.wake_spring();
            }
            if self.own_turn.is_some() {
                self.own_turn_kick = true;
            }
        }
        let typography_generation = crate::typography::generation(cx);
        if self.typography_generation != typography_generation {
            self.typography_generation = typography_generation;

            self.list.remeasure();
        }

        crate::attachments::flush_evicted(Some(window), cx);

        let released_diagrams = {
            let mut diagrams = self.diagrams.borrow_mut();
            let mut released = diagrams.begin_frame(crate::theme::style_generation());
            let list_width = f32::from(self.list.viewport_bounds().size.width);
            let column = if list_width > 0.0 {
                self.content_width
                    .min((list_width - self.right_reserve).max(1.0))
            } else {
                self.content_width
            };
            released.extend(diagrams.set_view((column.max(1.0), 480.0), window.scale_factor()));
            released
        };
        if !released_diagrams.is_empty() {
            crate::image_media::release_media(released_diagrams, cx);
        }

        if !self.route_exit_pending(cx)
            && (self.own_turn.is_some() || self.own_turn_kick)
            && !self.own_turn_scheduled
        {
            self.own_turn_scheduled = true;
            let entity = cx.weak_entity();
            window.on_next_frame(move |_, cx| {
                entity
                    .update(cx, |this: &mut Transcript, cx| {
                        this.own_turn_scheduled = false;
                        this.step_own_turn(cx);
                    })
                    .ok();
            });
        }

        if !self.route_exit_pending(cx)
            && self.pinned
            && !motion::reduced_motion(cx)
            && !self.spring_scheduled
            && self.spring_should_run()
        {
            self.spring_scheduled = true;
            let entity = cx.weak_entity();
            window.on_next_frame(move |_, cx| {
                entity
                    .update(cx, |this: &mut Transcript, cx| {
                        this.spring_scheduled = false;
                        this.step_spring(cx);
                    })
                    .ok();
            });
        }

        if self.viewport_finalize_pending && !self.viewport_finalize_scheduled {
            self.viewport_finalize_scheduled = true;
            let token = ViewportFinalizeToken {
                generation: self.viewport_generation,
                layout_revision: self.viewport_layout_revision,
            };
            let entity = cx.weak_entity();
            window.on_next_frame(move |_, cx| {
                entity
                    .update(cx, |this: &mut Transcript, cx| {
                        this.viewport_finalize_scheduled = false;
                        if !token.still_current(this.viewport_generation) {
                            if this.viewport_finalize_pending {
                                cx.notify();
                            }
                            return;
                        }
                        let distance = this.distance_from_bottom();
                        this.last_scroll_distance = distance;
                        this.show_jump_button = jump_visibility(this.show_jump_button, distance)
                            && !this.pinned
                            && !this.own_turn.as_ref().is_some_and(|turn| turn.held);
                        if token.layout_settled(this.viewport_layout_revision) {
                            this.viewport_finalize_pending = false;
                        }
                        cx.notify();
                    })
                    .ok();
            });
        }

        if self.user_collapse_scroll.is_some() && !self.user_collapse_scroll_scheduled {
            self.user_collapse_scroll_scheduled = true;
            let entity = cx.weak_entity();
            window.on_next_frame(move |_, cx| {
                entity
                    .update(cx, |this: &mut Transcript, cx| {
                        this.user_collapse_scroll_scheduled = false;
                        this.step_user_collapse_scroll(cx);
                    })
                    .ok();
            });
        }
        let rail = self.render_rail(cx);

        self.update_runway_minimum(cx);
        let list_el = crate::overscroll::overscroll(
            "transcript-overscroll",
            crate::overscroll::OverscrollSource::List(self.list.clone()),
            list(self.list.clone(), cx.processor(Self::render_row))
                .size_full()
                .with_sizing_behavior(gpui::ListSizingBehavior::Auto),
        );
        let content: AnyElement = if self.doc_override.is_some() {
            let scrolled_under_top = {
                let max = f32::from(self.list.max_offset_for_scrollbar().y);
                max - self.distance_from_bottom() > 1.0
            };
            crate::edge_fade::edge_faded(
                Theme::TRANSCRIPT_FADE_BAND,
                scrolled_under_top,
                false,
                list_el,
            )
            .into_any_element()
        } else {
            list_el.into_any_element()
        };
        let root = div()
            .relative()
            .size_full()
            .min_h_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(Self::on_selection_mouse_down),
            )
            .on_mouse_move(cx.listener(Self::on_selection_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_selection_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_selection_mouse_up))
            .on_scroll_wheel(cx.listener(Self::on_scroll_wheel))
            .child(crate::markdown::render::selection_frame_reset_for(
                cx.entity_id().as_u64(),
            ))
            .child(content)
            .child(rail);
        let root = root.children(self.render_image_menu(cx));
        let loader = self
            .loader_shown
            .then_some(self.loading)
            .flatten()
            .map(|loading| self.render_loader(loading, cx));
        let root = root.children(loader);

        if let Some(preview) = self.attachment_preview.clone() {
            let weak = cx.weak_entity();

            let natural_size = self
                .diagram_zoom
                .as_ref()
                .map(|source| size(px(source.width), px(source.height)));
            return root.child(crate::attachments::lightbox_with_size(
                window,
                &preview,
                &self.attachment_preview_focus,
                natural_size,
                move |window, cx| {
                    if let Ok(focus) = weak.update(cx, |this, cx| {
                        this.close_diagram_zoom(cx);
                        this.attachment_preview = None;
                        cx.notify();
                        this.attachment_preview_return_focus.take()
                    }) && let Some(focus) = focus
                    {
                        window.focus(&focus, cx);
                    }
                },
                cx,
            ));
        }
        root
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jump_button_stays_available_when_scrolling_down_until_near_bottom() {
        let mut shown = false;
        for distance in [500.0, 330.0, 319.0, 200.0, 100.0] {
            shown = jump_visibility(shown, distance);
            assert!(shown, "button vanished with {distance}px remaining");
        }
        assert!(!jump_visibility(shown, AT_BOTTOM_PX));
        assert!(!jump_visibility(false, 319.0));
        assert!(jump_visibility(false, 321.0));
    }

    #[gpui::test]
    fn a_glided_notch_leaves_the_bottom_and_stays_where_it_lands(cx: &mut gpui::TestAppContext) {
        struct Root(Entity<Transcript>);
        impl Render for Root {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                crate::smooth_scroll::smooth_scroll(self.0.clone())
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let transcript = cx.update(|cx| {
            gpui_base::init(cx);
            cx.set_global(Theme::dark());
            crate::settings::init(crate::settings::UiSettings::default(), dir.path(), cx);
            let state = cx.new(|_| AppState::new());
            state.update(cx, |state, _| {
                state.selected_chat = Some("chat".into());
                state.transcript_replayed = true;
                state.transcript = vec![assistant(
                    "reply",
                    MessageStatus::Complete,
                    vec![text_part("text", &"History.\n\n".repeat(120))],
                )];
                state.transcript_revision += 1;
            });
            cx.new(|cx| Transcript::new(state, cx))
        });
        transcript.update(cx, |this, cx| {
            this.rail_enabled = false;
            this.sync(cx);
        });
        let (_, cx) = cx.add_window_view(|_, _| Root(transcript.clone()));

        let frame = |cx: &mut gpui::VisualTestContext| {
            std::thread::sleep(Duration::from_millis(8));
            cx.update(|window, cx| {
                window.simulate_next_frame(cx);
                window.draw(cx).clear();
            });
        };
        for _ in 0..30 {
            frame(cx);
        }
        let distance = |cx: &mut gpui::VisualTestContext| {
            transcript.read_with(cx, |this, _| this.distance_from_bottom())
        };
        assert!(transcript.read_with(cx, |this, _| this.pinned));
        assert!(distance(cx) <= 1.0, "{}", distance(cx));

        transcript.update_in(cx, |this, window, cx| {
            this.on_scroll_wheel(
                &gpui::ScrollWheelEvent {
                    delta: gpui::ScrollDelta::Lines(gpui::point(0.0, 3.0)),
                    ..Default::default()
                },
                window,
                cx,
            );
            assert!(this.pinned, "a wheel the list never saw broke the pin");

            this.list_took_input = true;
            this.on_scroll_wheel(
                &gpui::ScrollWheelEvent {
                    delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(0.5))),
                    ..Default::default()
                },
                window,
                cx,
            );
            assert!(
                this.pinned && !this.input_escaped,
                "a trackpad took the escape"
            );
        });

        cx.simulate_event(gpui::ScrollWheelEvent {
            position: gpui::point(px(200.0), px(200.0)),
            delta: gpui::ScrollDelta::Lines(gpui::point(0.0, 3.0)),
            ..Default::default()
        });

        for _ in 0..50 {
            frame(cx);
        }
        assert!(
            !transcript.read_with(cx, |this, _| this.pinned),
            "scrolling up must release the bottom"
        );
        let landed = distance(cx);
        assert!(
            (landed - 60.0).abs() <= 1.0,
            "a 3-line notch scrolls 60px, as it does without smoothing: {landed}"
        );
    }

    #[gpui::test]
    fn departing_transcript_is_retained_only_until_hidden(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            gpui_base::init(cx);
            cx.set_global(Theme::dark());
            crate::settings::init(crate::settings::UiSettings::default(), dir.path(), cx);
            let state = cx.new(|_| AppState::new());
            let transcript = cx.new(|cx| Transcript::new(state.clone(), cx));
            transcript.update(cx, |transcript, cx| {
                transcript.retain_for_route_exit();
                transcript.chat_id = Some("departing".into());
                transcript.last_source = None;
                transcript.rows = vec![viewport_row("row", "message")];
                transcript.list.reset(1);
                transcript.sync(cx);
                assert_eq!(transcript.rows.len(), 1);
                assert!(transcript.route_exit_pending(cx));
                transcript.finish_route_exit(cx);
                assert!(transcript.rows.is_empty());
                assert!(transcript.chat_id.is_none());
                assert!(!transcript.route_exit_pending(cx));
            });
        });
    }
    use space_doc::MessagePart;

    fn with_tool_group_navigation(
        cx: &mut gpui::TestAppContext,
        run: impl FnOnce(Entity<AppState>, Entity<Transcript>, &mut gpui::App),
    ) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            gpui_base::init(cx);
            cx.set_global(Theme::dark());
            crate::settings::init(crate::settings::UiSettings::default(), dir.path(), cx);
            let state = cx.new(|_| AppState::new());
            let transcript = cx.new(|cx| Transcript::new(state.clone(), cx));
            transcript.update(cx, |this, _| this.retain_for_route_exit());
            replay_tool_group(&state, &transcript, "chat-a", cx);
            run(state, transcript, cx);
        });
    }

    fn replay_tool_group(
        state: &Entity<AppState>,
        transcript: &Entity<Transcript>,
        chat: &str,
        cx: &mut gpui::App,
    ) {
        state.update(cx, |state, _| {
            state.selected_chat = Some(chat.into());
            state.transcript_replayed = true;
            state.transcript = vec![assistant(
                "tools",
                MessageStatus::Complete,
                vec![tool_part("call", "pwd")],
            )];
            state.transcript_revision += 1;
        });
        transcript.update(cx, |this, cx| this.sync(cx));
    }

    fn assert_replayed_group_is_closed(transcript: &Entity<Transcript>, cx: &mut gpui::App) {
        transcript.update(cx, |this, cx| {
            let row = this
                .rows
                .iter()
                .find(|row| matches!(row.kind, RowKind::ToolGroup { .. }))
                .unwrap()
                .clone();
            let RowKind::ToolGroup {
                tools,
                auto_open,
                summary,
                ..
            } = &row.kind
            else {
                unreachable!()
            };
            assert!(!auto_open);
            let _ = this.render_tool_group(
                &row.id,
                tools,
                summary,
                *auto_open,
                None,
                false,
                &Theme::dark(),
                cx,
            );
            let reveal = &this.tool_group_reveals[&row.id];
            assert_eq!(
                reveal.rendered_open,
                Some(false),
                "history flashed open on its first render"
            );
            assert_eq!(
                reveal.rendered_height, 0.0,
                "history replayed a stale closing tween"
            );
            assert!(reveal.header_started_at.is_none());
            assert!(reveal.starts.iter().all(Option::is_none));
        });
    }

    #[gpui::test]
    fn tool_groups_stay_closed_on_populated_chat_attach(cx: &mut gpui::TestAppContext) {
        with_tool_group_navigation(cx, |state, transcript, cx| {
            for chat in ["chat-b", "chat-a", "chat-b"] {
                replay_tool_group(&state, &transcript, chat, cx);
                assert_replayed_group_is_closed(&transcript, cx);
            }
        });
    }

    #[gpui::test]
    fn tool_groups_stay_closed_after_rapid_new_chat_navigation(cx: &mut gpui::TestAppContext) {
        with_tool_group_navigation(cx, |state, transcript, cx| {
            for finish_exit in [false, true] {
                transcript.update(cx, |this, _| {
                    this.folds.insert(
                        "tools#g0".into(),
                        FoldState {
                            open: Some(false),
                            from: 120.0,
                            toggled_at: Some(Instant::now()),
                            disclosure_at: Some(Instant::now()),
                            ..Default::default()
                        },
                    );
                });
                state.update(cx, |state, cx| state.select_chat(None, cx));
                transcript.update(cx, |this, cx| {
                    this.sync(cx);
                    if finish_exit {
                        this.finish_route_exit(cx);
                    }
                });
                state.update(cx, |state, cx| state.select_chat(Some("chat-a".into()), cx));
                transcript.update(cx, |this, cx| this.sync(cx));
                replay_tool_group(&state, &transcript, "chat-a", cx);
                assert_replayed_group_is_closed(&transcript, cx);
            }
        });
    }

    #[gpui::test]
    fn tool_group_revisit_skips_batched_history_but_animates_live_arrivals(
        cx: &mut gpui::TestAppContext,
    ) {
        use space_doc::transcript_delta::{TranscriptFrame, diff_transcript};

        with_tool_group_navigation(cx, |state, transcript, cx| {
            let apply_frame = |frame, replay_baseline, cx: &mut gpui::App| {
                state.update(cx, |state, cx| {
                    state
                        .receive_transcript_update(
                            space_doc::TranscriptUpdate {
                                frame,
                                replay_baseline,
                                context_usage: None,
                            },
                            cx,
                        )
                        .unwrap();
                });
                transcript.update(cx, |this, cx| this.sync(cx));
            };
            let cached = vec![assistant(
                "tools",
                MessageStatus::Streaming,
                vec![tool_part("call", "pwd")],
            )];
            apply_frame(
                TranscriptFrame::reset(&cached),
                Some(space_doc::TranscriptBaseline::capture(&cached)),
                cx,
            );
            state.update(cx, |state, cx| state.select_chat(Some("chat-b".into()), cx));
            transcript.update(cx, |this, cx| this.sync(cx));

            let mut first_batch = cached.clone();
            first_batch[0].parts.extend([
                tool_part("away-1", "ls"),
                tool_part("away-2", "git status --short"),
            ]);
            let mut second_batch = first_batch.clone();
            second_batch[0].parts.extend([
                tool_part("away-3", "git diff --stat"),
                tool_part("away-4", "git log -1"),
            ]);

            state.update(cx, |state, cx| state.select_chat(Some("chat-a".into()), cx));
            transcript.update(cx, |this, cx| this.sync(cx));
            assert!(
                !transcript.read(cx).rows.is_empty(),
                "revisited transcript must have visible rows before the new watch responds"
            );
            apply_frame(
                TranscriptFrame::reset(&cached),
                Some(space_doc::TranscriptBaseline::capture(&cached)),
                cx,
            );
            let row_id: SharedString = "tools#g0".into();
            {
                let reveal = &transcript.read(cx).tool_group_reveals[&row_id];
                assert_eq!(reveal.starts.len(), 1);
                assert!(reveal.header_started_at.is_none());
                assert!(reveal.starts.iter().all(Option::is_none));
            }

            let mut historical_entrances = Vec::new();
            for (previous, next) in [(&cached, &first_batch), (&first_batch, &second_batch)] {
                let frame = diff_transcript(previous, next);
                assert!(matches!(&frame, TranscriptFrame::Delta { .. }));
                apply_frame(
                    frame,
                    Some(space_doc::TranscriptBaseline::capture(next)),
                    cx,
                );
                let reveal = &transcript.read(cx).tool_group_reveals[&row_id];
                assert_eq!(reveal.starts.len(), next[0].parts.len());
                assert!(reveal.header_started_at.is_none());
                historical_entrances.push(reveal.starts.iter().flatten().count());
            }

            let mut live = second_batch.clone();
            live[0].parts.push(tool_part("live-call", "git diff"));
            apply_frame(diff_transcript(&second_batch, &live), None, cx);
            let reveal = &transcript.read(cx).tool_group_reveals[&row_id];
            assert_eq!(reveal.starts.len(), 6);
            assert!(
                reveal.starts[5].is_some(),
                "a new live tool must retain its entrance after catch-up"
            );
            assert!(reveal.header_started_at.is_none());
            assert_eq!(
                historical_entrances,
                vec![0, 0],
                "tools accumulated while away must not acquire entrance animations in either catch-up batch"
            );
        });
    }

    #[test]
    fn background_preparation_reuses_unchanged_rows_and_replaces_same_length_text() {
        let mut worker = TranscriptPreparation::default();
        let original = vec![
            assistant(
                "a",
                MessageStatus::Complete,
                vec![MessagePart::Text {
                    id: "p".into(),
                    text: "alpha".into(),
                }],
            ),
            assistant("b", MessageStatus::Complete, vec![tool_part("t", "pwd")]),
        ];
        let first = worker
            .prepare(&space_doc::TranscriptUpdate {
                frame: space_doc::TranscriptFrame::reset(&original),
                context_usage: None,
                replay_baseline: Some(space_doc::TranscriptBaseline::capture(&original)),
            })
            .unwrap();
        let mut changed = original.clone();
        changed[0].parts = vec![MessagePart::Text {
            id: "p".into(),
            text: "omega".into(),
        }];
        let next = worker
            .prepare(&space_doc::TranscriptUpdate {
                frame: space_doc::diff_transcript(&original, &changed),
                context_usage: None,
                replay_baseline: None,
            })
            .unwrap();
        assert!(Arc::ptr_eq(&first.rows["b"], &next.rows["b"]));
        assert!(!Arc::ptr_eq(&first.rows["a"], &next.rows["a"]));
        assert!(diff_rows(&first.rows["a"], &next.rows["a"]).is_some());
    }

    #[gpui::test]
    fn prepared_whale_open_and_revisit_do_not_build_rows_on_ui(cx: &mut gpui::TestAppContext) {
        let (update, prepared, preparation_ms) = std::thread::spawn(|| {
            let entries = if let Ok(path) = std::env::var("SPACE_WHALE_SNAPSHOT") {
                let doc = space_doc::SessionDoc::init("fixture").unwrap();
                doc.doc().import(&std::fs::read(path).unwrap()).unwrap();
                space_doc::join_continuation_entries(doc.read_entries().unwrap())
            } else {
                vec![assistant("whale-turn", MessageStatus::Complete, (0..5000).map(|i| {
                    MessagePart::Text { id: format!("part-{i}"), text: format!("## Result {i}\n\n**Markdown** with `code` and [links](https://example.com).\n") }
                }).collect())]
            };
            let update = space_doc::TranscriptUpdate {
                replay_baseline: Some(space_doc::TranscriptBaseline::capture(&entries)),
                frame: space_doc::TranscriptFrame::Reset { reset: entries },
                context_usage: None,
            };
            let start = Instant::now();
            let prepared = TranscriptPreparation::default().prepare(&update).unwrap();
            (update, prepared, start.elapsed().as_millis())
        }).join().unwrap();
        with_tool_group_navigation(cx, |state, transcript, cx| {
            state.update(cx, |state, cx| state.select_chat(Some("whale".into()), cx));
            transcript.update(cx, |this, cx| this.sync(cx));
            FORBID_ROW_PREPARATION.with(|flag| flag.set(true));
            let start = Instant::now();
            state.update(cx, |state, cx| {
                state
                    .receive_opening_transcript_update(update, false, cx)
                    .unwrap();
                state
                    .prepared_transcripts
                    .insert("whale".into(), prepared.clone());
            });
            transcript.update(cx, |this, cx| this.sync(cx));
            let open_ms = start.elapsed().as_millis();
            assert!(!transcript.read(cx).rows.is_empty());
            assert!(
                transcript
                    .read(cx)
                    .tool_group_reveals
                    .values()
                    .all(|r| r.starts.iter().all(Option::is_none))
            );
            let start = Instant::now();
            state.update(cx, |state, cx| state.select_chat(None, cx));
            transcript.update(cx, |this, cx| this.sync(cx));
            state.update(cx, |state, cx| state.select_chat(Some("whale".into()), cx));
            transcript.update(cx, |this, cx| this.sync(cx));
            let revisit_ms = start.elapsed().as_millis();
            assert!(Arc::ptr_eq(
                &state.read(cx).prepared_transcripts["whale"],
                &prepared
            ));
            assert!(
                transcript
                    .read(cx)
                    .tool_group_reveals
                    .values()
                    .all(|r| r.starts.iter().all(Option::is_none))
            );
            FORBID_ROW_PREPARATION.with(|flag| flag.set(false));
            eprintln!(
                "background_preparation_ms={preparation_ms} ui_open_ms={open_ms} ui_revisit_ms={revisit_ms}"
            );
        });
    }

    #[gpui::test]
    fn opening_tail_full_history_and_cached_revisit_never_replay_tool_entrances(
        cx: &mut gpui::TestAppContext,
    ) {
        with_tool_group_navigation(cx, |state, transcript, cx| {
            state.update(cx, |state, cx| state.select_chat(Some("whale".into()), cx));
            transcript.update(cx, |this, cx| this.sync(cx));
            let preview = vec![assistant(
                "turn",
                MessageStatus::Streaming,
                vec![tool_part("tail-tool", "pwd")],
            )];
            let full = vec![assistant(
                "turn",
                MessageStatus::Streaming,
                vec![
                    tool_part("older-tool", "ls"),
                    MessagePart::Text {
                        id: "separator".into(),
                        text: "Earlier result".into(),
                    },
                    tool_part("tail-tool", "pwd"),
                ],
            )];
            let apply = |entries: &[SessionMessageEntry], pending, cx: &mut gpui::App| {
                state.update(cx, |state, cx| {
                    state
                        .receive_opening_transcript_update(
                            space_doc::TranscriptUpdate {
                                frame: space_doc::TranscriptFrame::reset(entries),
                                replay_baseline: Some(space_doc::TranscriptBaseline::capture(
                                    entries,
                                )),
                                context_usage: None,
                            },
                            pending,
                            cx,
                        )
                        .unwrap();
                });
                transcript.update(cx, |this, cx| this.sync(cx));
            };
            let assert_settled = |expected_tools, cx: &mut gpui::App| {
                let this = transcript.read(cx);
                assert_eq!(
                    this.tool_group_reveals
                        .values()
                        .map(|r| r.starts.len())
                        .sum::<usize>(),
                    expected_tools
                );
                for reveal in this.tool_group_reveals.values() {
                    assert!(
                        reveal.header_started_at.is_none(),
                        "historical header replayed"
                    );
                    assert!(
                        reveal.starts.iter().all(Option::is_none),
                        "historical tool replayed"
                    );
                }
            };
            apply(&preview, true, cx);
            assert_settled(1, cx);

            apply(&full, false, cx);
            assert_settled(2, cx);
            for _ in 0..3 {
                state.update(cx, |state, cx| state.select_chat(Some("away".into()), cx));
                transcript.update(cx, |this, cx| this.sync(cx));
                state.update(cx, |state, cx| state.select_chat(Some("whale".into()), cx));
                transcript.update(cx, |this, cx| this.sync(cx));
                assert_settled(2, cx);
                apply(&preview, true, cx);
                assert_settled(2, cx);
                apply(&full, false, cx);
                assert_settled(2, cx);
            }
            let mut live = full.clone();
            live[0].parts.push(tool_part("new-live-tool", "git status"));
            state.update(cx, |state, cx| {
                state
                    .receive_transcript_update(
                        space_doc::TranscriptUpdate {
                            frame: space_doc::diff_transcript(&full, &live),
                            replay_baseline: None,
                            context_usage: None,
                        },
                        cx,
                    )
                    .unwrap();
            });
            transcript.update(cx, |this, cx| this.sync(cx));
            let this = transcript.read(cx);
            let tail = &this.tool_group_reveals[&SharedString::from("turn#g1")];
            assert!(tail.header_started_at.is_none());
            assert!(
                tail.starts[0].is_none(),
                "existing tool must remain settled"
            );
            assert!(tail.starts[1].is_some(), "new live tool must still animate");
        });
    }

    #[gpui::test]
    fn tool_group_replay_cutoff_survives_coalesced_live_updates(cx: &mut gpui::TestAppContext) {
        with_tool_group_navigation(cx, |state, transcript, cx| {
            let history = vec![assistant(
                "tools",
                MessageStatus::Streaming,
                vec![tool_part("call", "pwd"), tool_part("away", "ls")],
            )];
            let mut live = history.clone();
            live[0].parts.push(tool_part("live", "git diff"));
            live.push(assistant(
                "new-live-group",
                MessageStatus::Streaming,
                vec![tool_part("new", "git status")],
            ));
            state.update(cx, |state, cx| {
                let frame = space_doc::diff_transcript(&state.transcript, &history);
                state
                    .receive_transcript_update(
                        space_doc::TranscriptUpdate {
                            frame,
                            context_usage: None,
                            replay_baseline: Some(space_doc::TranscriptBaseline::capture(&history)),
                        },
                        cx,
                    )
                    .unwrap();

                state
                    .receive_transcript_update(
                        space_doc::TranscriptUpdate {
                            frame: space_doc::diff_transcript(&history, &live),
                            context_usage: None,
                            replay_baseline: None,
                        },
                        cx,
                    )
                    .unwrap();
            });
            transcript.update(cx, |this, cx| {
                this.sync(cx);
                let reveal = &this.tool_group_reveals[&SharedString::from("tools#g0")];
                assert!(reveal.header_started_at.is_none());
                assert!(reveal.starts[..2].iter().all(Option::is_none));
                assert!(
                    reveal.starts[2].is_some(),
                    "live tail was swallowed by the replay"
                );
                let new_group = &this.tool_group_reveals[&SharedString::from("new-live-group#g0")];
                assert!(new_group.header_started_at.is_some());
                assert!(new_group.starts[0].is_some());
            });
        });
    }

    #[gpui::test]
    fn tool_group_interleaved_history_preserves_live_animation_epochs(
        cx: &mut gpui::TestAppContext,
    ) {
        with_tool_group_navigation(cx, |state, transcript, cx| {
            let apply = |entries: &[SessionMessageEntry], baseline, cx: &mut gpui::App| {
                state.update(cx, |state, cx| {
                    let frame = space_doc::diff_transcript(&state.transcript, entries);
                    state
                        .receive_transcript_update(
                            space_doc::TranscriptUpdate {
                                frame,
                                replay_baseline: baseline,
                                context_usage: None,
                            },
                            cx,
                        )
                        .unwrap();
                });
                transcript.update(cx, |this, cx| this.sync(cx));
            };

            let mut entries = vec![assistant(
                "mixed",
                MessageStatus::Streaming,
                vec![tool_part("live-a", "pwd"), tool_part("live-b", "pwd")],
            )];
            apply(&entries, None, cx);
            let row: SharedString = "mixed#g0".into();
            let starts = transcript.read(cx).tool_group_reveals[&row].starts.clone();
            assert!(starts.iter().all(Option::is_some));
            let header = transcript.read(cx).tool_group_reveals[&row].header_started_at;
            entries[0].parts.insert(0, tool_part("old-a", "pwd"));
            entries[0].parts.insert(2, tool_part("old-b", "pwd"));
            let mut historical = entries.clone();
            historical[0].parts.retain(|p| p.id().starts_with("old"));
            apply(
                &entries,
                Some(space_doc::TranscriptBaseline::capture(&historical)),
                cx,
            );
            let reveal = &transcript.read(cx).tool_group_reveals[&row];
            assert_eq!(reveal.starts, vec![None, starts[0], None, starts[1]]);
            assert_eq!(reveal.header_started_at, header);

            entries[0].parts.push(tool_part("old-c", "pwd"));
            historical[0].parts.push(tool_part("old-c", "pwd"));
            entries[0].parts.push(tool_part("live-c", "pwd"));
            apply(
                &entries,
                Some(space_doc::TranscriptBaseline::capture(&historical)),
                cx,
            );
            let reveal = &transcript.read(cx).tool_group_reveals[&row];
            assert_eq!(reveal.starts[..5], [None, starts[0], None, starts[1], None]);
            assert!(reveal.starts[5].is_some());
        });
    }

    #[gpui::test]
    fn tool_group_first_live_arrival_after_empty_replay_animates(cx: &mut gpui::TestAppContext) {
        with_tool_group_navigation(cx, |state, transcript, cx| {
            state.update(cx, |state, cx| {
                state.select_chat(Some("new-chat".into()), cx);
                state
                    .receive_transcript_update(
                        space_doc::TranscriptUpdate {
                            frame: space_doc::TranscriptFrame::reset(&[]),
                            context_usage: None,
                            replay_baseline: Some(Default::default()),
                        },
                        cx,
                    )
                    .unwrap();
            });
            transcript.update(cx, |this, cx| this.sync(cx));
            let live = vec![assistant(
                "first",
                MessageStatus::Streaming,
                vec![tool_part("first-call", "pwd")],
            )];
            state.update(cx, |state, cx| {
                state
                    .receive_transcript_update(
                        space_doc::TranscriptUpdate {
                            frame: space_doc::diff_transcript(&[], &live),
                            context_usage: None,
                            replay_baseline: None,
                        },
                        cx,
                    )
                    .unwrap();
            });
            transcript.update(cx, |this, cx| {
                this.sync(cx);
                let reveal = &this.tool_group_reveals[&SharedString::from("first#g0")];
                assert!(reveal.header_started_at.is_some());
                assert!(reveal.starts[0].is_some());
            });
        });
    }

    #[gpui::test]
    fn tool_group_live_reset_does_not_become_history(cx: &mut gpui::TestAppContext) {
        with_tool_group_navigation(cx, |state, transcript, cx| {
            let mut live = state.read(cx).transcript.clone();
            for ix in 0..5 {
                live.push(assistant(
                    &format!("live-{ix}"),
                    MessageStatus::Streaming,
                    vec![tool_part("call", "pwd")],
                ));
            }
            state.update(cx, |state, cx| {
                let frame = space_doc::diff_transcript(&state.transcript, &live);
                assert!(matches!(&frame, space_doc::TranscriptFrame::Reset { .. }));
                state
                    .receive_transcript_update(
                        space_doc::TranscriptUpdate {
                            frame,
                            context_usage: None,
                            replay_baseline: None,
                        },
                        cx,
                    )
                    .unwrap();
            });
            transcript.update(cx, |this, cx| {
                this.sync(cx);
                for ix in 0..5 {
                    let reveal =
                        &this.tool_group_reveals[&SharedString::from(format!("live-{ix}#g0"))];
                    assert!(reveal.header_started_at.is_some());
                    assert!(reveal.starts[0].is_some());
                }
            });
        });
    }

    #[gpui::test]
    fn tool_group_navigation_keeps_user_pins_and_new_arrivals(cx: &mut gpui::TestAppContext) {
        with_tool_group_navigation(cx, |state, transcript, cx| {
            transcript.update(cx, |this, _| {
                this.folds.insert(
                    "tools#g0".into(),
                    FoldState {
                        open: Some(true),
                        ..Default::default()
                    },
                );
            });
            state.update(cx, |state, cx| state.select_chat(None, cx));
            transcript.update(cx, |this, cx| this.sync(cx));

            replay_tool_group(&state, &transcript, "chat-a", cx);
            transcript.update(cx, |this, cx| {
                let row = this.rows[0].clone();
                let RowKind::ToolGroup {
                    tools,
                    auto_open,
                    summary,
                    ..
                } = &row.kind
                else {
                    panic!("expected tools")
                };
                let _ = this.render_tool_group(
                    &row.id,
                    tools,
                    summary,
                    *auto_open,
                    None,
                    false,
                    &Theme::dark(),
                    cx,
                );
                assert_eq!(this.folds[&row.id].open, Some(true));
                assert_eq!(this.tool_group_reveals[&row.id].rendered_open, Some(true));
                assert!(
                    this.tool_group_reveals[&row.id]
                        .starts
                        .iter()
                        .all(Option::is_none)
                );
            });
            state.update(cx, |state, _| {
                state.transcript.push(assistant(
                    "live-tools",
                    MessageStatus::Streaming,
                    vec![tool_part("new-call", "ls")],
                ));
                state.transcript_revision += 1;
            });
            transcript.update(cx, |this, cx| {
                this.sync(cx);
                let row = this.rows.last().unwrap().clone();
                let RowKind::ToolGroup {
                    tools,
                    auto_open,
                    summary,
                    ..
                } = &row.kind
                else {
                    panic!("expected tools")
                };
                assert!(*auto_open);
                let _ = this.render_tool_group(
                    &row.id,
                    tools,
                    summary,
                    *auto_open,
                    None,
                    false,
                    &Theme::dark(),
                    cx,
                );
                let reveal = &this.tool_group_reveals[&row.id];
                assert!(reveal.header_started_at.is_some());
                assert!(reveal.starts.iter().all(Option::is_some));
                assert_eq!(reveal.rendered_open, Some(true));
            });
        });
    }

    #[test]
    fn resizing_details_does_not_restart_group_disclosure() {
        let now = Instant::now();
        let fold = FoldState {
            toggled_at: Some(now),
            ..Default::default()
        };
        assert_eq!(tool_disclosure_progress(true, fold, now), 1.0);
        assert_eq!(tool_disclosure_progress(false, fold, now), 0.0);
    }

    #[test]
    fn connector_intersection_is_tessellated_only_once() {
        let mut path = PathBuilder::fill().with_style(gpui::PathStyle::Fill(
            gpui::FillOptions::default().with_fill_rule(gpui::FillRule::NonZero),
        ));
        activity_ribbon(
            &mut path,
            &[point(px(0.0), px(0.0)), point(px(0.0), px(10.0))],
        );
        activity_ribbon(
            &mut path,
            &[point(px(-5.0), px(5.0)), point(px(5.0), px(5.0))],
        );
        let path = path.build().unwrap();
        let area: f32 = path
            .vertices
            .chunks_exact(3)
            .map(|triangle| {
                let a = triangle[0].xy_position;
                let b = triangle[1].xy_position;
                let c = triangle[2].xy_position;
                (f32::from(b.x - a.x) * f32::from(c.y - a.y)
                    - f32::from(b.y - a.y) * f32::from(c.x - a.x))
                .abs()
                    / 2.0
            })
            .sum();
        assert!(
            (area - 19.0).abs() < 0.001,
            "overlap must contribute once: {area}"
        );
    }

    #[test]
    fn file_badge_icon_well_counter_shades_each_appearance() {
        for (mut theme, base) in [
            (Theme::dark(), crate::theme::grey(48)),
            (Theme::light(), crate::theme::grey(230)),
        ] {
            theme.surface_treatment = space_theme::SurfaceTreatment::Opaque;
            let badge = crate::theme::flatten(theme.ink(0.06), base);
            let icon_well = crate::theme::flatten(crate::file_icons::well_bg(&theme), badge);
            let contrast = crate::theme::contrast_ratio(icon_well, badge);

            match theme.appearance {
                crate::theme::Appearance::Dark => assert!(icon_well.l < badge.l),
                crate::theme::Appearance::Light => assert!(icon_well.l > badge.l),
            }
            assert!(contrast > 1.04, "icon well must remain visible: {contrast}");
            assert!(
                contrast < 1.20,
                "icon well must not become a harsh split surface: {contrast}"
            );
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn file_badge_icon_well_uses_more_coverage_on_frost() {
        for mut theme in [Theme::dark(), Theme::light()] {
            theme.surface_treatment = space_theme::SurfaceTreatment::Opaque;
            let opaque_alpha = crate::file_icons::well_bg(&theme).a;
            theme.surface_treatment = space_theme::SurfaceTreatment::Frosted;
            let frosted = crate::file_icons::well_bg(&theme);
            let badge = crate::theme::flatten(theme.ink(0.06), theme.bg);
            let icon_well = crate::theme::flatten(frosted, badge);
            let contrast = crate::theme::contrast_ratio(icon_well, badge);

            assert!(opaque_alpha > 0.0 && opaque_alpha < 1.0);
            assert!(frosted.a > opaque_alpha && frosted.a < 1.0);
            assert!(
                contrast > 1.03,
                "frosted icon well must remain visible: {contrast}"
            );
            assert!(
                contrast < 1.20,
                "frosted icon well must not become a harsh split surface: {contrast}"
            );
        }
    }

    #[test]
    fn selection_scroll_ramps_at_viewport_edges() {
        let bounds = Bounds::new(
            gpui::point(px(10.0), px(20.0)),
            gpui::size(px(300.0), px(200.0)),
        );
        assert_eq!(
            selection_scroll_step(bounds, gpui::point(px(20.0), px(120.0))),
            0.0
        );
        assert!(selection_scroll_step(bounds, gpui::point(px(20.0), px(20.0))) < 0.0);
        assert!(selection_scroll_step(bounds, gpui::point(px(20.0), px(220.0))) > 0.0);
        assert!(
            selection_scroll_step(bounds, gpui::point(px(20.0), px(220.0)))
                > selection_scroll_step(bounds, gpui::point(px(20.0), px(200.0)))
        );
    }

    #[test]
    fn live_row_parse_work_is_bounded_per_commit() {
        let mut live_parsers = HashMap::new();
        let mut tree_cache = HashMap::new();
        let paragraph = "A paragraph of streaming prose that keeps arriving.\n\n";
        let commits = 120usize;
        let mut text = String::new();
        let mut total_parsed = 0usize;
        for i in 0..commits {
            let chunk = &paragraph[..paragraph.len() / 2];
            text.push_str(if i % 2 == 0 {
                chunk
            } else {
                &paragraph[paragraph.len() / 2..]
            });
            let (tree, outcome) =
                parse_for_row(true, "e1#p1", &text, &mut live_parsers, &mut tree_cache);
            assert!(!tree.blocks.is_empty());
            let ParseOutcome::Incremental {
                parsed_bytes,
                stable_prefix_blocks,
            } = outcome
            else {
                panic!("streaming commit must take the incremental path");
            };
            total_parsed += parsed_bytes;

            assert!(
                parsed_bytes <= 3 * paragraph.len(),
                "commit {i}: parsed {parsed_bytes} bytes — not bounded by the tail window"
            );

            assert!(stable_prefix_blocks + 2 >= tree.blocks.len().saturating_sub(1));
        }

        let final_len = text.len();
        let full_reparse_cost = commits * final_len / 2;
        assert!(total_parsed <= commits * 3 * paragraph.len());
        assert!(
            total_parsed * 10 < full_reparse_cost,
            "total parsed {total_parsed} vs full-reparse ~{full_reparse_cost}"
        );

        let (_, outcome) = parse_for_row(false, "e1#p1", &text, &mut live_parsers, &mut tree_cache);
        assert_eq!(outcome, ParseOutcome::Handoff);

        let (_, outcome) = parse_for_row(false, "e1#p1", &text, &mut live_parsers, &mut tree_cache);
        assert_eq!(outcome, ParseOutcome::Cached);
    }

    #[test]
    fn stationary_spring_does_not_keep_requesting_frames() {
        let mut spring = StickSpring::new();
        let mut pos = 600.0;
        for _ in 0..120 {
            let next = spring.step(pos, 600.0, 1.0);
            assert_eq!(next, pos);
            assert!(!StickSpring::needs_frame(600.0 - next));
            pos = next;
        }

        let target = 900.0;
        let mut moving_frames = 0;
        while StickSpring::needs_frame(target - pos) && moving_frames < 600 {
            let next = spring.step(pos, target, 1.0);
            assert!(next >= pos && next <= target);
            pos = next;
            moving_frames += 1;
        }
        assert_eq!(pos, target);
        assert!(moving_frames > 1 && moving_frames < 600);
        assert!(!StickSpring::needs_frame(0.0));
    }

    #[test]
    fn estimated_height_growth_at_the_bottom_cannot_keep_spring_awake() {
        let mut spring = StickSpring::new();

        for frame in 0..120 {
            let target = 10000.0 + frame as f32 * 400.0;
            let next = spring.step(target, target, 1.0);
            assert_eq!(next, target);
            assert!(!StickSpring::needs_frame(target - next));
        }
        assert!(spring.target_vel() > 1.0, "exercise a nonzero estimate");
    }

    #[test]
    fn spring_converges_to_a_fixed_target() {
        let mut spring = StickSpring::new();
        let target = 400.0;
        let mut pos = 0.0;
        let mut frames = 0;
        while pos < target && frames < 600 {
            pos = spring.step(pos, target, 1.0);
            frames += 1;
        }
        assert_eq!(pos, target, "spring must land exactly on the target");
        assert!(
            frames < 300,
            "400px should converge within 5s of frames, took {frames}"
        );

        for _ in 0..120 {
            pos = spring.step(pos, target, 1.0);
            assert_eq!(pos, target);
        }
        assert!(spring.is_idle(), "no residual motion at rest");
    }

    #[test]
    fn spring_never_overshoots_or_oscillates() {
        let mut spring = StickSpring::new();
        let target = 250.0;
        let mut pos = 0.0;
        let mut last = pos;
        for _ in 0..600 {
            pos = spring.step(pos, target, 1.0);
            assert!(pos <= target, "overshoot: {pos} > {target}");
            assert!(
                pos >= last - 1e-3,
                "oscillation: position moved backwards {last} -> {pos}"
            );
            last = pos;
        }
        assert_eq!(pos, target);
    }

    #[test]
    fn spring_feed_forward_tracks_constant_growth() {
        let growth = 2.0;
        let mut spring = StickSpring::new();
        let mut target = 600.0;
        let mut pos = 600.0;
        let mut deltas: Vec<f32> = Vec::new();
        for frame in 0..400 {
            target += growth;
            let next = spring.step(pos, target, 1.0);
            if frame >= 200 {
                deltas.push(next - pos);
            }
            pos = next;
        }

        let mean = deltas.iter().sum::<f32>() / deltas.len() as f32;
        assert!(
            (mean - growth).abs() < 0.2,
            "steady-state speed {mean} should track growth {growth}"
        );

        for d in &deltas {
            assert!(*d > 0.0, "viewport stalled mid-stream");
            assert!(*d < growth * 3.0, "viewport jumped: {d}px in one frame");
        }

        assert!((spring.target_vel() - growth).abs() < 0.3);

        assert!(target - pos <= SPRING_CHASE_MAX_LEAD + growth);
    }

    #[test]
    fn spring_feed_forward_resets_when_target_shrinks() {
        let mut spring = StickSpring::new();
        let mut pos = 0.0;
        for i in 1..=50 {
            pos = spring.step(pos, 100.0 + i as f32 * 4.0, 1.0);
        }
        assert!(spring.target_vel() > 1.0);

        spring.step(pos.min(120.0), 120.0, 1.0);
        assert_eq!(spring.target_vel(), 0.0);
    }

    #[test]
    fn spring_catchup_frames_glide_instead_of_teleporting() {
        let target = 300.0;
        let mut a = StickSpring::new();
        let mut pos_a = 0.0;
        for _ in 0..5 {
            pos_a = a.step(pos_a, target, 1.0);
        }
        let mut b = StickSpring::new();
        let pos_b = b.step(0.0, target, 5.0);
        assert!((pos_a - pos_b).abs() < 1.0, "{pos_a} vs {pos_b}");
        assert!(pos_b <= target);
    }

    #[test]
    fn restick_is_direction_aware() {
        assert!(!Transcript::should_restick(20.0, 0.0));
        assert!(!Transcript::should_restick(69.0, 30.0));

        assert!(Transcript::should_restick(69.0, 120.0));
        assert!(Transcript::should_restick(0.0, 30.0));

        assert!(!Transcript::should_restick(200.0, 300.0));

        assert!(!Transcript::should_restick(50.0, 50.0));
    }

    #[test]
    fn only_a_stream_at_the_bottom_gets_a_hard_end_anchor() {
        assert!(should_anchor_live_stream(true, 0.0, true));
        assert!(should_anchor_live_stream(true, AT_BOTTOM_PX, true));

        assert!(!should_anchor_live_stream(true, AT_BOTTOM_PX + 0.1, true));
        assert!(!should_anchor_live_stream(false, 0.0, true));

        assert!(!should_anchor_live_stream(true, 0.0, false));
    }

    fn viewport_row(id: &str, entry_id: &str) -> Row {
        Row {
            id: id.into(),
            version: 0,
            turn_start: true,
            kind: RowKind::ErrorChip {
                message: SharedString::default(),
            },
            entry_id: entry_id.into(),
            timestamp: None,
            copy_text: None,
            compact_fold: None,
        }
    }

    #[test]
    fn viewport_anchor_tracks_a_stable_row_across_replay() {
        let rows = vec![
            viewport_row("a", "entry-a"),
            viewport_row("b", "entry-b"),
            viewport_row("c", "entry-c"),
        ];
        let anchor = ViewportAnchor::capture(
            &rows,
            ListOffset {
                item_ix: 1,
                offset_in_item: px(23.0),
            },
        )
        .expect("visible row");

        let replay = vec![
            viewport_row("new", "entry-new"),
            viewport_row("a", "entry-a"),
            viewport_row("b", "entry-b"),
            viewport_row("c", "entry-c"),
        ];
        let restored = anchor.resolve(&replay).expect("restored row");
        assert_eq!(restored.item_ix, 2);
        assert_eq!(restored.offset_in_item, px(23.0));
    }

    #[test]
    fn viewport_anchor_has_entry_and_index_fallbacks() {
        let rows = vec![
            viewport_row("a", "entry-a"),
            viewport_row("b", "entry-b"),
            viewport_row("old-block", "entry-c"),
        ];
        let anchor = ViewportAnchor::capture(
            &rows,
            ListOffset {
                item_ix: 2,
                offset_in_item: px(31.0),
            },
        )
        .expect("visible row");

        let reshaped = vec![
            viewport_row("a", "entry-a"),
            viewport_row("b", "entry-b"),
            viewport_row("inserted", "entry-new"),
            viewport_row("new-block", "entry-c"),
        ];
        let same_entry = anchor.resolve(&reshaped).expect("entry fallback");
        assert_eq!(same_entry.item_ix, 3);
        assert_eq!(same_entry.offset_in_item, px(0.0));

        let entry_removed = vec![viewport_row("a", "entry-a"), viewport_row("b", "entry-b")];
        let clamped = anchor.resolve(&entry_removed).expect("index fallback");
        assert_eq!(clamped.item_ix, 1);
        assert_eq!(clamped.offset_in_item, px(0.0));
    }

    #[test]
    fn optimistic_echo_cannot_consume_a_historical_viewport_before_replay() {
        let history = vec![viewport_row("historical", "historical-entry")];
        let saved = SavedViewport::capture(&history, ListOffset::default(), false, 480.0, None)
            .expect("historical viewport");
        let echo_only = vec![viewport_row("echo", "echo-entry")];

        assert!(
            saved.resolve(&echo_only, false).is_none(),
            "an unrelated echo is not an authoritative index fallback"
        );
        assert_eq!(
            saved
                .resolve(&echo_only, true)
                .expect("populated replay may use an index fallback")
                .offset
                .item_ix,
            0
        );
        assert!(TranscriptReplayState::Empty.authoritative_empty());
        assert!(!TranscriptReplayState::Empty.allows_fallback());
        assert!(!TranscriptReplayState::Pending.allows_fallback());
        assert!(TranscriptReplayState::Populated.allows_fallback());

        let echo_viewport =
            SavedViewport::capture(&echo_only, ListOffset::default(), false, 0.0, None)
                .expect("echo viewport");
        assert!(
            echo_viewport.resolve(&echo_only, false).is_some(),
            "the exact optimistic row is safe before replay"
        );
    }

    #[test]
    fn saved_viewport_preserves_and_releases_an_active_turn_runway() {
        let rows = vec![viewport_row("prompt", "prompt")];
        let own_turn = OwnTurnAnchor {
            chat_id: "chat-a".into(),
            message_id: "prompt".into(),
            held: true,
            positioned: true,
            seen_prompt: true,
        };
        let saved = SavedViewport::capture(
            &rows,
            ListOffset {
                item_ix: 0,
                offset_in_item: px(0.0),
            },
            false,
            0.0,
            Some(&own_turn),
        )
        .expect("active chat viewport");
        let SavedViewport::Anchored {
            own_turn: Some(saved_turn),
            ..
        } = &saved
        else {
            panic!("an active turn must keep its runway with the viewport");
        };
        assert!(saved_turn.held);
        assert!(saved_turn.positioned);

        let restored = saved
            .resolve(&rows, false)
            .expect("exact queued echo survives an empty replay");
        let restored_turn = restored.own_turn.expect("valid restored runway");
        assert!(!restored_turn.held);
        assert!(!restored_turn.positioned);
        assert!(restored_turn.seen_prompt);

        let list_state = ListState::new(rows.len(), ListAlignment::Bottom, px(0.0));
        list_state.reset(0);
        list_state.splice(0..0, rows.len());
        list_state.scroll_to(restored.offset);
        assert_eq!(list_state.logical_scroll_top().item_ix, 0);
        assert_eq!(list_state.logical_scroll_top().offset_in_item, px(0.0));

        assert!(
            SavedViewport::capture(&[], ListOffset::default(), false, 0.0, Some(&own_turn))
                .is_none(),
            "an empty rapid-switch replay must not overwrite the older snapshot"
        );
    }

    #[test]
    fn own_turn_waits_for_its_first_echo_then_retires_if_it_disappears() {
        let mut turn = OwnTurnAnchor {
            chat_id: "chat-a".into(),
            message_id: "prompt".into(),
            held: true,
            positioned: false,
            seen_prompt: false,
        };

        assert!(turn.observe_prompt(false), "fresh send waits one state gap");
        assert!(turn.observe_prompt(true), "echo activates the runway");
        assert!(turn.seen_prompt);
        assert!(
            !turn.observe_prompt(false),
            "failed echo retires the activated runway"
        );
    }

    #[test]
    fn queued_turn_waits_for_its_bubble_without_replacing_the_live_turn() {
        let live_rows = vec![viewport_row("live", "live-prompt")];
        let mut pending = PendingQueuedTurns::default();
        pending.register("chat-a".into(), "queued-prompt".into());

        assert_eq!(
            pending.take_latest_materialized("chat-a", &live_rows),
            None,
            "queue-panel insertion alone must not claim a transcript anchor"
        );
        assert_eq!(pending.len(), 1, "the queued id remains armed");

        let materialized = vec![
            viewport_row("live", "live-prompt"),
            viewport_row("queued", "queued-prompt"),
        ];
        assert_eq!(
            pending.take_latest_materialized("chat-a", &materialized),
            Some("queued-prompt".into()),
            "the stable id promotes only when its real bubble appears"
        );
        assert_eq!(pending.len(), 0);
    }

    #[test]
    fn newest_materialized_queue_turn_owns_a_batched_transcript_frame() {
        let mut pending = PendingQueuedTurns::default();
        pending.register("chat-a".into(), "queued-a".into());
        pending.register("chat-b".into(), "other-chat".into());
        pending.register("chat-a".into(), "queued-b".into());
        let rows = vec![viewport_row("a", "queued-a"), viewport_row("b", "queued-b")];

        assert_eq!(
            pending.take_latest_materialized("chat-a", &rows),
            Some("queued-b".into())
        );
        assert_eq!(pending.len(), 1, "another chat's candidate is preserved");
    }

    #[test]
    fn restored_viewport_discards_a_failed_optimistic_turn() {
        let outgoing = vec![viewport_row("prompt", "prompt")];
        let own_turn = OwnTurnAnchor {
            chat_id: "chat-a".into(),
            message_id: "prompt".into(),
            held: true,
            positioned: true,
            seen_prompt: true,
        };
        let saved = SavedViewport::capture(
            &outgoing,
            ListOffset::default(),
            false,
            420.0,
            Some(&own_turn),
        )
        .expect("outgoing viewport");

        let replay = vec![viewport_row("older", "older")];
        let restored = saved.resolve(&replay, true).expect("index fallback");
        assert!(restored.own_turn.is_none());
        assert_eq!(restored.offset.item_ix, 0);
        assert_eq!(restored.distance_from_bottom, 420.0);
    }

    #[test]
    fn pinned_viewports_follow_tail_and_the_cache_is_bounded() {
        let rows = vec![viewport_row("row", "entry")];
        let pinned = SavedViewport::capture(&rows, ListOffset::default(), true, 999.0, None)
            .expect("pinned viewport");
        assert!(matches!(pinned, SavedViewport::FollowTail));

        let mut cache = SavedViewportCache::default();
        for ix in 0..MAX_SAVED_VIEWPORTS + 8 {
            cache.insert(format!("chat-{ix}"), SavedViewport::FollowTail);
        }
        assert_eq!(cache.len(), MAX_SAVED_VIEWPORTS);
        assert!(cache.get_cloned_and_touch("chat-0").is_none());
        assert!(
            cache
                .get_cloned_and_touch(&format!("chat-{}", MAX_SAVED_VIEWPORTS + 7))
                .is_some()
        );
    }

    #[test]
    fn reopening_the_oldest_cached_chat_protects_it_from_the_next_eviction() {
        let mut cache = SavedViewportCache::default();
        for ix in 0..MAX_SAVED_VIEWPORTS {
            cache.insert(format!("chat-{ix}"), SavedViewport::FollowTail);
        }

        assert!(cache.get_cloned_and_touch("chat-0").is_some());
        cache.insert("outgoing-new".into(), SavedViewport::FollowTail);

        assert!(cache.by_chat.contains_key("chat-0"));
        assert!(!cache.by_chat.contains_key("chat-1"));
        assert!(cache.by_chat.contains_key("outgoing-new"));
    }

    #[test]
    fn viewport_finalization_waits_for_current_generation_and_stable_layout() {
        let token = ViewportFinalizeToken {
            generation: 7,
            layout_revision: 11,
        };
        assert!(token.still_current(7));
        assert!(!token.still_current(8));
        assert!(token.layout_settled(11));
        assert!(!token.layout_settled(12));
    }

    fn parse(_: &str, text: &str) -> Arc<BlockTree> {
        Arc::new(parse_full(text))
    }

    fn assistant(id: &str, status: MessageStatus, parts: Vec<MessagePart>) -> SessionMessageEntry {
        SessionMessageEntry {
            id: id.into(),
            role: MessageRole::Assistant,
            parts,
            created_at: 0,
            device_id: "dev".into(),
            status: Some(status),
            continuation_of: None,
            duration_ms: None,
        }
    }

    fn text_part(id: &str, text: &str) -> MessagePart {
        MessagePart::Text {
            id: id.into(),
            text: text.into(),
        }
    }

    fn reasoning_part(id: &str, text: &str) -> MessagePart {
        MessagePart::Reasoning {
            id: id.into(),
            text: text.into(),
        }
    }

    fn user_entry(id: &str, text: &str) -> SessionMessageEntry {
        SessionMessageEntry {
            role: MessageRole::User,
            ..assistant(id, MessageStatus::Complete, vec![text_part("t0", text)])
        }
    }

    fn switch_entry(from_harness: Option<&str>, to_harness: Option<&str>) -> SessionMessageEntry {
        SessionMessageEntry {
            id: "switch:1".into(),
            role: MessageRole::System,
            parts: vec![MessagePart::Switch {
                id: "switch:1".into(),
                from: "Claude Code".into(),
                to: "Codex".into(),
                from_harness: from_harness.map(Into::into),
                to_harness: to_harness.map(Into::into),
            }],
            created_at: 1,
            device_id: "dev".into(),
            status: Some(MessageStatus::Complete),
            continuation_of: None,
            duration_ms: None,
        }
    }

    #[test]
    fn provider_switch_seam_is_one_marker_row_carrying_both_providers() {
        let rows = rows_for_entry(
            &switch_entry(Some("claude-code"), Some("codex")),
            false,
            false,
            &mut parse,
        );
        assert_eq!(rows.len(), 1);
        assert!(rows[0].timestamp.is_none(), "a seam has no metadata strip");
        match &rows[0].kind {
            RowKind::SwitchMarker {
                from,
                to,
                from_harness,
                to_harness,
            } => {
                assert_eq!(from.as_ref(), "Claude Code");
                assert_eq!(to.as_ref(), "Codex");
                assert_eq!(*from_harness, Some(HarnessId::ClaudeCode));
                assert_eq!(*to_harness, Some(HarnessId::Codex));
            }
            _ => panic!("expected a switch marker row"),
        }

        for (from, to) in [(None, None), (Some("some-future-agent"), Some("codex"))] {
            let rows = rows_for_entry(&switch_entry(from, to), false, false, &mut parse);
            match &rows[0].kind {
                RowKind::SwitchMarker { from_harness, .. } => assert_eq!(*from_harness, None),
                _ => panic!("expected a switch marker row"),
            }
        }

        let version = |from: Option<&str>| {
            rows_for_entry(&switch_entry(from, Some("codex")), false, false, &mut parse)[0].version
        };
        assert_ne!(version(Some("claude-code")), version(Some("cursor")));
    }

    fn question_entry(
        resolved: bool,
        answers: Option<Vec<space_proto::UserInputAnswer>>,
    ) -> SessionMessageEntry {
        SessionMessageEntry {
            id: "m-ask".into(),
            role: MessageRole::Assistant,
            parts: vec![MessagePart::Input {
                id: "r1".into(),
                request_id: "r1".into(),
                questions: vec![space_proto::UserInputQuestion {
                    id: "q".into(),
                    header: "Recherche".into(),
                    question: "How deep should the research go?".into(),
                    options: vec!["Quick".into(), "Deep dive".into()],
                    multi_select: false,
                    prefill: None,
                    multiline: false,
                }],
                resolved,
                answers,
            }],
            created_at: 1,
            device_id: "dev".into(),
            status: Some(MessageStatus::Complete),
            continuation_of: None,
            duration_ms: None,
        }
    }

    #[test]
    fn question_chip_carries_what_was_answered_and_rekeys_when_it_lands() {
        let picked = |label: &str| {
            Some(vec![space_proto::UserInputAnswer {
                question_id: "q".into(),
                labels: vec![label.into()],
            }])
        };
        let outcome = |entry: &SessionMessageEntry| {
            let rows = rows_for_entry(entry, false, false, &mut parse);
            match &rows[0].kind {
                RowKind::InputChip { outcome, .. } => outcome.clone(),
                _ => panic!("expected a question chip"),
            }
        };
        assert_eq!(outcome(&question_entry(false, None)), InputOutcome::Pending);
        assert_eq!(
            outcome(&question_entry(true, None)),
            InputOutcome::Unrecorded
        );
        assert!(matches!(
            outcome(&question_entry(true, Some(vec![]))),
            InputOutcome::Closed(_)
        ));
        match outcome(&question_entry(true, picked("Deep dive"))) {
            InputOutcome::Answered(lines) => {
                assert_eq!(lines[0].to_string(), "Recherche → Deep dive")
            }
            other => panic!("{other:?}"),
        }

        let base = question_entry(true, picked("Quick"));
        let version = |entry: &SessionMessageEntry| {
            rows_for_entry(entry, false, false, &mut parse)[0].version
        };
        for changed in [
            question_entry(true, None),
            question_entry(true, picked("Qu1ck")),
        ] {
            assert_ne!(
                entry_fingerprint(&changed, false),
                entry_fingerprint(&base, false)
            );
            assert_ne!(version(&changed), version(&base));
        }
    }

    #[test]
    fn provider_switch_seam_sits_close_over_the_message_it_switched() {
        let seam = rows_for_entry(
            &switch_entry(Some("claude-code"), Some("codex")),
            false,
            false,
            &mut parse,
        );
        let prompt = rows_for_entry(&user_entry("u1", "hi"), false, false, &mut parse);
        assert_eq!(top_gap_for(Some(&seam[0]), &prompt[0]), USER_CAPTION_GAP);
        assert_eq!(top_gap_for(None, &seam[0]), Theme::SPACE_LG);
    }

    #[test]
    fn messages_the_agent_sent_read_as_messages_not_tools() {
        let send = |id: &str, tool: &str, input: serde_json::Value| MessagePart::Tool {
            id: id.into(),
            call: ToolCall::Mcp {
                server: "space".into(),
                tool: tool.into(),
                input: Some(input),
            },
            is_error: false,
            resolved: false,
            output: None,
            diff: None,
            output_ref: None,
            output_bytes: None,
            diff_ref: None,
            diff_stats: None,
            subagent_ref: None,
            subagent_status: None,
            subagent_tail: None,
        };
        let entry = assistant(
            "a1",
            MessageStatus::Complete,
            vec![
                tool_part("k0", "ls"),
                send(
                    "k1",
                    "send_message",
                    serde_json::json!({ "chat": "Windows lane", "text": "Run it." }),
                ),
                send(
                    "k2",
                    "send_messages",
                    serde_json::json!({ "requests": [{ "chat": "a", "text": "one" }, { "chat": "b", "text": "two" }] }),
                ),
            ],
        );
        let rows = rows_for_entry(&entry, false, false, &mut parse);

        assert_eq!(rows.len(), 4);
        assert!(matches!(rows[0].kind, RowKind::ToolGroup { .. }));
        let RowKind::SentMessage {
            to,
            pending,
            failed,
        } = &rows[1].kind
        else {
            panic!("expected a sent message");
        };
        assert_eq!(
            (to.as_ref(), *pending, *failed),
            ("Windows lane", true, false)
        );
        assert!(matches!(&rows[3].kind, RowKind::SentMessage { to, .. } if to.as_ref() == "b"));

        let compact = rows_for_entry(&entry, false, true, &mut parse);
        assert!(
            compact
                .iter()
                .filter(|row| matches!(row.kind, RowKind::SentMessage { .. }))
                .all(|row| row.compact_fold.as_deref() == Some("a1#work"))
        );
    }

    #[test]
    fn agent_messages_show_their_sender_over_the_body() {
        let id = "cd27c5c2-0000-4000-8000-000000000000";
        let text = format!(
            "[Message from Space chat zgui prod: Windows (WING-PC) (cd27c5c2). Reply to it with the Space `send_message` tool, chat {id}.]\n\nWindows lane: done."
        );
        let rows = rows_for_entry(&user_entry("u1", &text), false, false, &mut parse);
        let RowKind::User {
            text: shown,
            sender,
            ..
        } = &rows[0].kind
        else {
            panic!("expected a user row");
        };
        assert_eq!(shown.as_ref(), "Windows lane: done.");
        assert_eq!(
            sender.as_ref(),
            Some(&AgentSender {
                chat_id: id.into(),

                title: "zgui prod: Windows (WING-PC)".into(),
            })
        );

        let untitled = format!(
            "[Message from Space chat cd27c5c2. Reply to it with the Space `send_message` tool, chat {id}.]\n\nhi"
        );
        let (sender, body) = agent_message_sender(&untitled).unwrap();
        assert_eq!((sender.title.as_ref(), body), ("cd27c5c2", "hi"));

        assert!(agent_message_sender("[Message from Space chat x]\n\nhi").is_none());
    }

    #[test]
    fn prompts_written_in_markdown_render_it() {
        let markdown = |text: &str| {
            let rows = rows_for_entry(&user_entry("u1", text), false, false, &mut parse);
            let RowKind::User { markdown, .. } = &rows[0].kind else {
                panic!("expected a user row");
            };
            markdown.clone()
        };
        let tree = markdown("Keep **this**\nand `that`\n\n- one\n- two")
            .unwrap()
            .full;
        assert_eq!(tree.blocks.len(), 2);

        let Block::Paragraph { runs } = &tree.blocks[0].block else {
            panic!("expected a paragraph");
        };
        assert!(runs.iter().any(|run| run.text.contains('\n')));

        assert!(markdown("just a question\n\nand another").is_none());

        let link = space_proto::attachment_mentions::attachment_mention_link(1, Some("notes.md"));
        assert!(markdown(&format!("**read** {link}")).is_none());

        let routed = "[Message from Space chat cd27c5c2. Reply to it with the Space `send_message` tool, chat cd27c5c2-0000-4000-8000-000000000000.]\n\nRun `cargo test`.";
        assert!(markdown(routed).is_some());
    }

    #[test]
    fn long_prompts_fold_to_their_leading_markdown() {
        let markdown = |text: &str| {
            let rows = rows_for_entry(&user_entry("u1", text), false, false, &mut parse);
            let RowKind::User { markdown, .. } = &rows[0].kind else {
                panic!("expected a user row");
            };
            markdown.clone().unwrap()
        };
        let lines = USER_COLLAPSED_LINES + USER_FOLD_OVERDRAW_LINES;

        assert!(markdown("**short**\n\n- one\n- two").folded.is_none());

        let report: String = (1..=240).map(|i| format!("{i}. **case {i}**\n")).collect();
        let report = markdown(&format!("## Sweep\n\n{report}"));
        let folded = report.folded.unwrap();
        assert_eq!(folded.blocks.len(), 2);
        let Block::List { items, .. } = &folded.blocks[1].block else {
            panic!("expected the list");
        };
        assert_eq!(items.len(), lines - 1);
        let Block::List { items: all, .. } = &report.full.blocks[1].block else {
            panic!("expected the list");
        };

        assert_eq!(items[..], all[..items.len()]);

        let fence: String = (1..=50).map(|i| format!("line {i}\n")).collect();
        let fenced = markdown(&format!("Run:\n\n```\n{fence}```\n\nthen **this**"));
        let folded = fenced.folded.unwrap();
        assert_eq!(folded.blocks.len(), 2);
        let Block::CodeBlock { code, .. } = &folded.blocks[1].block else {
            panic!("expected the fence");
        };
        assert_eq!(code.lines().count(), lines - 2);
        assert!(code.starts_with("line 1\nline 2"));
    }

    #[test]
    fn generated_image_owner_candidates_and_same_length_corrections() {
        assert_eq!(
            generated_image_devices("owner", &["host".into(), "local".into(), "owner".into()]),
            vec!["owner", "host", "local"]
        );
        assert_eq!(
            generated_image_devices("", &["host".into(), "host".into(), "".into()]),
            vec!["host"]
        );
        let entries: Vec<SessionMessageEntry> =
            serde_json::from_str(include_str!("../tests/fixtures/generated-images.json")).unwrap();
        let entry = &entries[0];
        let original = entry_fingerprint(entry, false);
        let row_version = rows_for_entry(entry, false, false, &mut parse)[0].version;
        for field in 0..4 {
            let mut changed = entry.clone();
            if field == 0 {
                changed.device_id = "another-owner".into();
            } else if let MessagePart::Image {
                path,
                name,
                mime_type,
                ..
            } = &mut changed.parts[0]
            {
                match field {
                    1 => *path = path.replace("loaded", "edited"),
                    2 => *name = "corrected.png".into(),
                    _ => *mime_type = "image/gif".into(),
                }
            }
            assert_ne!(entry_fingerprint(&changed, false), original);
            assert_ne!(
                rows_for_entry(&changed, false, false, &mut parse)[0].version,
                row_version
            );
        }
        for entry in entries {
            let rows = rows_for_entry(&entry, false, false, &mut parse);
            assert_eq!(rows.len(), 1);
            assert!(rows[0].turn_start);
            assert_eq!(
                rows[0].timestamp.is_some(),
                entry.status == Some(MessageStatus::Complete)
            );
            assert!(rows[0].copy_text.is_none());
        }
    }

    #[gpui::test]
    fn expanded_tool_call_text_drag_selects(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            gpui_base::init(cx);
            cx.set_global(Theme::dark());
        });
        let command = "cat /workspace/src/main.rs";
        struct Detail;
        impl Render for Detail {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let theme = Theme::of(cx).clone();
                div()
                    .w(px(600.0))
                    .child(render::selection_frame_reset_for(7))
                    .child(detail_body(
                        &ToolDetail::Output {
                            lines: vec!["cat /workspace/src/main.rs".into()],
                            truncated_by: 0,
                        },
                        None,
                        "probe",
                        &theme,
                    ))
            }
        }
        let (_, cx) = cx.add_window_view(|_, _| Detail);
        cx.run_until_parked();
        let bounds = render::selection_test_bounds("probe-0");
        let start = bounds.origin + gpui::point(px(1.0), bounds.size.height / 2.0);
        let end = start + gpui::point(bounds.size.width + px(40.0), px(0.0));
        cx.simulate_mouse_down(start, MouseButton::Left, gpui::Modifiers::default());
        cx.simulate_mouse_move(end, Some(MouseButton::Left), gpui::Modifiers::default());
        cx.simulate_mouse_up(end, MouseButton::Left, gpui::Modifiers::default());
        assert_eq!(
            crate::markdown::selection::selected_text().as_deref(),
            Some(command)
        );
        crate::markdown::selection::clear_if_owner("probe-0");
    }

    #[gpui::test]
    fn generated_image_click_opens_lightbox_and_escape_restores_focus(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            gpui_base::init(cx);
            cx.set_global(Theme::dark());
            crate::settings::init(crate::settings::UiSettings::default(), dir.path(), cx);
        });
        let state = cx.new(|_| AppState::new());
        let transcript = cx.new(|cx| Transcript::new(state, cx));
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgba8(64, 48)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        crate::attachments::store_loaded_for(
            &crate::attachments::AttachmentKey::new(
                "preview-owner",
                "/fixture/preview.png",
                Some("image/png"),
            ),
            "generated.png".into(),
            Arc::new(gpui::Image::from_bytes(
                gpui::ImageFormat::Png,
                bytes.into_inner(),
            )),
        );
        struct PreviewFixture(Entity<Transcript>);
        impl Render for PreviewFixture {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                if self.0.read(cx).attachment_preview.is_some() {
                    self.0.clone().into_any_element()
                } else {
                    self.0.update(cx, |this, cx| {
                        this.render_generated_image(
                            &"preview".into(),
                            "preview-owner",
                            "/fixture/preview.png",
                            "generated.png",
                            "image/png",
                            cx,
                        )
                    })
                }
            }
        }
        let (fixture, cx) = cx.add_window_view(|_, _| PreviewFixture(transcript.clone()));
        cx.run_until_parked();
        cx.simulate_click(gpui::point(px(20.0), px(20.0)), gpui::Modifiers::default());
        let return_focus = transcript.read_with(cx, |this, _| {
            assert!(this.attachment_preview.is_some());
            this.attachment_preview_return_focus
                .clone()
                .expect("preview remembers the image button focus")
        });

        fixture.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        cx.simulate_keystrokes("escape");
        transcript.read_with(cx, |this, _| assert!(this.attachment_preview.is_none()));
        cx.update(|window, _| assert!(return_focus.is_focused(window)));
    }

    #[gpui::test]
    fn generated_image_fixture_uses_cache_and_retries(cx: &mut gpui::TestAppContext) {
        use crate::attachments::*;
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            gpui_base::init(cx);
            cx.set_global(Theme::dark());
            crate::settings::init(crate::settings::UiSettings::default(), dir.path(), cx);
            let state = cx.new(|_| AppState::new());
            let transcript = cx.new(|cx| Transcript::new(state, cx));
            let entries: Vec<SessionMessageEntry> =
                serde_json::from_str(include_str!("../tests/fixtures/generated-images.json"))
                    .unwrap();
            let mut bytes = std::io::Cursor::new(Vec::new());
            image::DynamicImage::new_rgba8(64, 48)
                .write_to(&mut bytes, image::ImageFormat::Png)
                .unwrap();
            let image = Arc::new(gpui::Image::from_bytes(
                gpui::ImageFormat::Png,
                bytes.into_inner(),
            ));
            store_loaded_for(
                &AttachmentKey::new(
                    "fixture-owner",
                    "/fixture/generated-loaded.png",
                    Some("image/png"),
                ),
                "generated.png".into(),
                image,
            );
            assert!(begin_load_for(&AttachmentKey::new(
                "fixture-owner",
                "/fixture/generated-loading.png",
                Some("image/png")
            )));
            store_error_for(&AttachmentKey::new(
                "fixture-owner",
                "/fixture/generated-unavailable.png",
                Some("image/png"),
            ));
            transcript.update(cx, |this, cx| {
                this.rows = entries
                    .iter()
                    .flat_map(|entry| rows_for_entry(entry, false, false, &mut parse))
                    .collect();
                for (ix, expected) in ["loaded", "loading", "error"].into_iter().enumerate() {
                    let RowKind::GeneratedImage {
                        owner,
                        path,
                        mime_type,
                        ..
                    } = &this.rows[ix].kind
                    else {
                        panic!("image row")
                    };
                    let (owner, path, mime_type) = (owner.clone(), path.clone(), mime_type.clone());
                    let devices = this.generated_attachment_owner_ids(&owner, cx);
                    let snapshot = this.attachment_state(&devices, &path, Some(&mime_type), cx);
                    match expected {
                        "loaded" => assert!(matches!(snapshot, AttachmentSnapshot::Loaded(_))),
                        "loading" => assert!(matches!(snapshot, AttachmentSnapshot::Loading)),
                        _ => assert!(matches!(snapshot, AttachmentSnapshot::Error { .. })),
                    }
                }
                assert!(
                    this.attachment_loads.is_empty(),
                    "cache repaint must not fetch"
                );
                assert_eq!(this.attachment_retries.len(), 1);
                let keys = this.protected_attachment_keys(cx);
                for entry in &entries {
                    let MessagePart::Image { path, .. } = &entry.parts[0] else {
                        unreachable!()
                    };
                    assert!(!keys.contains(&("fixture-owner".into(), path.clone())));
                }
                this.refresh_protected_attachments(cx);
                this.rows.clear();
                assert!(this.protected_attachment_keys(cx).is_empty());
                this.refresh_protected_attachments(cx);
            });
        });
    }

    #[gpui::test]
    fn reply_markdown_images_draw_only_from_their_own_chat(cx: &mut gpui::TestAppContext) {
        use crate::attachments::{
            AttachmentKey, AttachmentSnapshot, attachment_snapshot_for, store_loaded_for,
        };
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            gpui_base::init(cx);
            cx.set_global(Theme::dark());
            crate::settings::init(crate::settings::UiSettings::default(), dir.path(), cx);
        });
        let chat = |id: &str| space_proto::Chat {
            id: id.into(),
            device_id: "reply-host".into(),
            title: None,
            archived: false,
            cwd: Some("/fixture/reply".into()),
            branch: None,
            checkout_id: None,
            source_context: None,
            config: None,
            last_message_preview: None,
            last_message_at: None,
            created_at: chrono::DateTime::UNIX_EPOCH,
            harness_session_id: None,
            harness_session_cwd: None,
            harness_session_harness: None,
            parent_chat_id: None,
            space_id: None,
            last_seen_at: None,
            room_gen: None,
        };
        let state = cx.new(|_| {
            let mut state = AppState::new();
            state.chats = vec![chat("reply-chat"), chat("reply-other")];
            state
        });
        let transcript = cx.new(|cx| Transcript::new(state, cx));
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgba8(64, 48)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        let shown = "/fixture/reply/shots/before.png";
        store_loaded_for(
            &AttachmentKey::chat_image("reply-host", "reply-chat", shown, "image/png"),
            "before.png".into(),
            Arc::new(gpui::Image::from_bytes(
                gpui::ImageFormat::Png,
                bytes.into_inner(),
            )),
        );
        let text = "![before](shots/before.png)\n\n![web](https://example.com/a.png)\n\n![later](later.png)";
        let entry = assistant("a", MessageStatus::Complete, vec![text_part("t", text)]);
        transcript.update(cx, |this, _| {
            this.chat_id = Some("reply-chat".into());
            this.rows = rows_for_entry(&entry, false, false, &mut parse);
        });
        struct RowsFixture(Entity<Transcript>);
        impl Render for RowsFixture {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                if self.0.read(cx).attachment_preview.is_some() {
                    return self.0.clone().into_any_element();
                }
                self.0.update(cx, |this, cx| {
                    let rows: Vec<_> = (0..this.rows.len())
                        .map(|ix| this.render_row(ix, window, cx))
                        .collect();
                    div().w(px(700.0)).children(rows).into_any_element()
                })
            }
        }
        let (fixture, cx) = cx.add_window_view(|_, _| RowsFixture(transcript.clone()));
        cx.run_until_parked();

        assert!(matches!(
            attachment_snapshot_for(&AttachmentKey::chat_image(
                "reply-host",
                "reply-chat",
                "/fixture/reply/later.png",
                "image/png",
            )),
            AttachmentSnapshot::Error { .. }
        ));
        let image = cx
            .debug_bounds("reply-image")
            .expect("the chat's own image is drawn");
        cx.simulate_click(image.center(), gpui::Modifiers::default());
        transcript.read_with(cx, |this, _| {
            let preview = this
                .attachment_preview
                .as_ref()
                .expect("the lightbox opens");
            assert_eq!(preview.name.as_ref(), "before.png");
        });

        transcript.update(cx, |this, _| this.attachment_preview = None);
        fixture.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        let image = cx.debug_bounds("reply-image").expect("drawn again");
        cx.simulate_mouse_down(
            image.center(),
            gpui::MouseButton::Right,
            gpui::Modifiers::default(),
        );
        transcript.read_with(cx, |this, _| {
            let menu = this.image_menu.as_open().expect("the image menu opens");
            assert_eq!(menu.path, shown);
            assert_eq!(menu.devices, ["reply-host"]);
            assert_eq!(
                menu.chat_image,
                Some(("reply-chat".to_owned(), "image/png"))
            );
        });

        transcript.update(cx, |this, cx| {
            this.close_image_menu(cx);
            this.chat_id = Some("reply-other".into());
        });
        fixture.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert!(cx.debug_bounds("reply-image").is_none());

        transcript.update(cx, |this, cx| {
            this.chat_id = Some("reply-chat".into());
            this.doc_override = Some("reply-doc".into());
            assert!(this.reply_chat(cx).is_none());
        });
    }

    #[test]
    fn generated_image_builds_one_row_outside_tools_and_copy() {
        let image = MessagePart::Image {
            id: "i:image".into(),
            path: "/uploads/i.png".into(),
            name: "generated.png".into(),
            mime_type: "image/png".into(),
        };
        let entry = assistant("a", MessageStatus::Complete, vec![image.clone()]);
        let rows = rows_for_entry(&entry, false, false, &mut parse);
        assert_eq!(rows.len(), 1);
        assert!(rows[0].turn_start);
        assert!(rows[0].copy_text.is_none());
        assert!(matches!(&rows[0].kind, RowKind::GeneratedImage { owner, .. } if owner == "dev"));
        let entry = assistant(
            "a",
            MessageStatus::Complete,
            vec![
                text_part("t", "before"),
                tool_part("i", "generate"),
                image,
                text_part("t2", "after"),
            ],
        );
        let rows = rows_for_entry(&entry, false, false, &mut parse);
        assert_eq!(rows.len(), 4);
        assert!(matches!(rows[1].kind, RowKind::ToolGroup { .. }));
        assert!(matches!(rows[2].kind, RowKind::GeneratedImage { .. }));
    }

    #[test]
    fn reasoning_joins_the_tool_group_accordion() {
        let entry = assistant(
            "a1",
            MessageStatus::Complete,
            vec![
                reasoning_part("r0", "planning the first step"),
                tool_part("t1", "ls"),
                reasoning_part("r2", "now the second step"),
                tool_part("t3", "pwd"),
            ],
        );
        let rows = rows_for_entry(&entry, false, false, &mut parse);
        assert_eq!(rows.len(), 1, "one combined accordion row");
        let RowKind::ToolGroup { tools, .. } = &rows[0].kind else {
            panic!("expected a tool group");
        };
        assert_eq!(tools.len(), 4);
        assert_eq!(tools[0].kind, ToolItemKind::Thought);
        assert_eq!(tools[2].kind, ToolItemKind::Thought);
        assert_eq!(tools[1].kind, ToolItemKind::Call);
        assert_eq!(tools[3].kind, ToolItemKind::Call);

        assert!(matches!(
            tools[0].detail.as_deref(),
            Some(ToolDetail::Thought { lines, .. }) if !lines.is_empty()
        ));
        let summary = tool_group_summary(&tools);
        assert!(summary.starts_with("Thought 2 times"), "{summary}");
        assert!(summary.contains("2 commands"), "{summary}");

        let entry = assistant(
            "a2",
            MessageStatus::Complete,
            vec![reasoning_part("r0", "just thinking")],
        );
        let rows = rows_for_entry(&entry, false, false, &mut parse);
        assert_eq!(rows.len(), 1);
        let RowKind::ToolGroup { tools, .. } = &rows[0].kind else {
            panic!("expected a tool group");
        };
        assert_eq!(tool_group_summary(&tools), "Thought process");

        let entry = assistant(
            "a3",
            MessageStatus::Complete,
            vec![reasoning_part("r0", "   ")],
        );
        assert!(rows_for_entry(&entry, false, false, &mut parse).is_empty());
    }

    #[test]
    fn live_thought_streams_open_and_settles_closed() {
        let entry = assistant(
            "a1",
            MessageStatus::Streaming,
            vec![reasoning_part("r0", "thinking hard")],
        );
        let rows = rows_for_entry(&entry, false, false, &mut parse);
        let RowKind::ToolGroup {
            tools, auto_open, ..
        } = &rows[0].kind
        else {
            panic!("expected a tool group");
        };

        assert!(*auto_open);
        assert!(!tools[0].resolved);

        let entry = assistant(
            "a2",
            MessageStatus::Streaming,
            vec![
                reasoning_part("r0", "thinking hard"),
                text_part("t1", "answer"),
            ],
        );
        let rows = rows_for_entry(&entry, false, false, &mut parse);
        let RowKind::ToolGroup { tools, .. } = &rows[0].kind else {
            panic!("expected a tool group");
        };
        assert!(tools[0].resolved, "a followed thought is settled");
    }

    fn compact_visible(rows: &[Row]) -> Vec<&Row> {
        rows.iter()
            .filter(|row| row.compact_fold.is_none())
            .collect()
    }

    #[test]
    fn compact_mode_folds_the_whole_turn_into_one_collapsed_group() {
        let entry = assistant(
            "a1",
            MessageStatus::Complete,
            vec![
                reasoning_part("r0", "thinking about it"),
                tool_part("t1", "ls"),
                text_part("n1", "checking the layout now"),
                tool_part("t2", "pwd"),
                text_part("r1", "All done — here is the answer."),
            ],
        );
        let rows = rows_for_entry(&entry, false, true, &mut parse);
        let visible = compact_visible(&rows);
        assert_eq!(visible.len(), 2, "collapsed: work header + the reply");
        let RowKind::ToolGroup {
            tools,
            auto_open,
            compact_shell,
            ..
        } = &visible[0].kind
        else {
            panic!("expected a tool group");
        };
        assert!(*compact_shell);
        assert!(!*auto_open, "the work group never opens itself");
        assert_eq!(tools.len(), 4);
        assert_eq!(tools[0].kind, ToolItemKind::Thought);
        assert_eq!(tools[1].kind, ToolItemKind::Call);
        assert_eq!(tools[2].kind, ToolItemKind::Note);
        assert_eq!(tools[3].kind, ToolItemKind::Call);
        assert!(matches!(visible[1].kind, RowKind::Markdown { .. }));
        let summary = tool_group_summary(tools);
        assert!(summary.contains("wrote a note"), "{summary}");
        assert!(summary.contains("Ran 2 commands"), "{summary}");
        assert!(summary.contains("Thought process"), "{summary}");

        assert!(rows.iter().any(|row| {
            row.compact_fold.is_some() && matches!(row.kind, RowKind::Markdown { .. })
        }));
        assert!(rows.iter().any(|row| {
            row.compact_fold.is_some()
                && matches!(
                    &row.kind,
                    RowKind::ToolGroup {
                        compact_shell: false,
                        ..
                    }
                )
        }));
        let RowKind::ToolGroup { worked_secs, .. } = &visible[0].kind else {
            panic!("expected a tool group");
        };
        assert_eq!(*worked_secs, None, "no duration stamped on the fixture");
    }

    #[test]
    fn compact_mode_carries_worked_for_duration_on_the_work_group() {
        let mut entry = assistant(
            "a1",
            MessageStatus::Complete,
            vec![tool_part("t0", "ls"), text_part("r0", "done")],
        );
        entry.duration_ms = Some(310_000);
        let rows = rows_for_entry(&entry, false, true, &mut parse);
        let RowKind::ToolGroup { worked_secs, .. } = &rows[0].kind else {
            panic!("expected a tool group");
        };
        assert_eq!(*worked_secs, Some(310));
        assert_eq!(worked_for_label(310), "Worked for 5m 10s");
        assert_eq!(worked_for_label(95), "Worked for 1m 35s");

        let streaming = assistant("a1", MessageStatus::Streaming, vec![tool_part("t0", "ls")]);
        let mut streaming = streaming;
        streaming.duration_ms = Some(310_000);
        let rows = rows_for_entry(&streaming, false, true, &mut parse);
        let RowKind::ToolGroup { worked_secs, .. } = &rows[0].kind else {
            panic!("expected a tool group");
        };
        assert_eq!(
            *worked_secs, None,
            "live compact groups keep the working trailer, not a settled duration"
        );

        let mut zero = assistant(
            "a1",
            MessageStatus::Complete,
            vec![tool_part("t0", "ls"), text_part("r0", "done")],
        );
        zero.duration_ms = Some(0);
        let rows = rows_for_entry(&zero, false, true, &mut parse);
        let RowKind::ToolGroup { worked_secs, .. } = &rows[0].kind else {
            panic!("expected a tool group");
        };
        assert_eq!(
            *worked_secs, None,
            "a zero stamp is a real finish, not a missing field to guess from"
        );

        let missing = assistant(
            "a1",
            MessageStatus::Complete,
            vec![tool_part("t0", "ls"), text_part("r0", "done")],
        );
        let rows = rows_for_entry(&missing, false, true, &mut parse);
        let RowKind::ToolGroup { worked_secs, .. } = &rows[0].kind else {
            panic!("expected a tool group");
        };
        assert_eq!(
            *worked_secs, None,
            "pre-durationMs history keeps the tool summary"
        );
    }

    #[test]
    fn compact_mode_keeps_reply_rows_and_skips_empty_groups() {
        let entry = assistant(
            "a1",
            MessageStatus::Complete,
            vec![text_part("t0", "just an answer")],
        );
        let rows = rows_for_entry(&entry, false, true, &mut parse);
        assert_eq!(rows.len(), 1);
        assert!(matches!(rows[0].kind, RowKind::Markdown { .. }));

        let entry = assistant(
            "a2",
            MessageStatus::Complete,
            vec![
                tool_part("t0", "ls"),
                text_part("r0", "first half"),
                text_part("r1", "second half"),
            ],
        );
        let rows = rows_for_entry(&entry, false, true, &mut parse);
        let visible = compact_visible(&rows);
        assert_eq!(visible.len(), 3, "work header + two reply parts");
        assert!(matches!(visible[0].kind, RowKind::ToolGroup { .. }));
        assert!(matches!(visible[1].kind, RowKind::Markdown { .. }));
        assert!(matches!(visible[2].kind, RowKind::Markdown { .. }));
        assert!(
            rows.iter().any(|row| {
                row.compact_fold.is_some()
                    && matches!(
                        &row.kind,
                        RowKind::ToolGroup {
                            compact_shell: false,
                            ..
                        }
                    )
            }),
            "expanded work restores the ordinary tool group"
        );
    }

    #[test]
    fn compact_mode_stays_collapsed_while_streaming() {
        let entry = assistant(
            "a1",
            MessageStatus::Streaming,
            vec![
                reasoning_part("r0", "thinking"),
                tool_part("t1", "ls"),
                text_part("r1", "streaming the answer"),
            ],
        );
        let rows = rows_for_entry(&entry, false, true, &mut parse);
        let visible = compact_visible(&rows);
        assert_eq!(visible.len(), 1, "the streaming text tail folds too");
        let RowKind::ToolGroup {
            tools, auto_open, ..
        } = &visible[0].kind
        else {
            panic!("expected a tool group");
        };
        assert!(!*auto_open);
        assert_eq!(tools.len(), 3);
        assert_eq!(tools[2].kind, ToolItemKind::Note);
        assert!(rows.iter().any(|row| {
            row.compact_fold.is_some()
                && matches!(
                    row.kind,
                    RowKind::LiveMarkdown { .. } | RowKind::Markdown { .. }
                )
        }));

        let done = assistant("a1", MessageStatus::Complete, entry.parts.clone());
        let rows = rows_for_entry(&done, false, true, &mut parse);
        let visible = compact_visible(&rows);
        assert_eq!(visible.len(), 2);
        assert!(matches!(visible[0].kind, RowKind::ToolGroup { .. }));
        assert!(matches!(visible[1].kind, RowKind::Markdown { .. }));
    }

    #[test]
    fn compact_mode_keeps_input_and_error_chips_visible() {
        let entry = assistant(
            "a1",
            MessageStatus::Complete,
            vec![
                tool_part("t0", "ls"),
                MessagePart::Error {
                    id: "e1".into(),
                    message: "boom".into(),
                },
                tool_part("t1", "pwd"),
                text_part("r0", "the answer"),
            ],
        );
        let rows = rows_for_entry(&entry, false, true, &mut parse);
        let visible = compact_visible(&rows);
        assert_eq!(visible.len(), 3);
        assert!(matches!(visible[0].kind, RowKind::ToolGroup { .. }));
        assert!(matches!(visible[1].kind, RowKind::ErrorChip { .. }));
        assert!(matches!(visible[2].kind, RowKind::Markdown { .. }));
        assert!(visible[1].compact_fold.is_none());
        let RowKind::ToolGroup { tools, .. } = &visible[0].kind else {
            unreachable!();
        };
        assert_eq!(tools.len(), 2, "the error didn't split the work group");
    }

    #[test]
    fn compact_fold_geometry_reports_prefix_own_and_total() {
        let entry = assistant(
            "a1",
            MessageStatus::Complete,
            vec![
                tool_part("t1", "ls"),
                text_part("n1", "checking the layout"),
                tool_part("t2", "pwd"),
                text_part("r0", "the answer"),
            ],
        );
        let rows = rows_for_entry(&entry, false, true, &mut parse);
        let work_id: SharedString = "a1#work".into();
        let folded_ixs: Vec<usize> = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| row.compact_fold.is_some())
            .map(|(ix, _)| ix)
            .collect();
        assert_eq!(folded_ixs.len(), 3, "fixture produces three body rows");
        let mut heights = HashMap::new();
        for (ix, row_ix) in folded_ixs.iter().enumerate() {
            heights.insert(
                rows[*row_ix].id.clone(),
                Rc::new(Cell::new(100.0 * (ix + 1) as f32)),
            );
        }
        let (prefix, own, total) = compact_fold_geometry(&rows, &heights, &work_id, folded_ixs[1]);
        assert_eq!(prefix, 100.0);
        assert_eq!(own, 200.0);
        assert_eq!(total, 600.0);

        let mut rows = rows.clone();
        rows.push(Row {
            compact_fold: Some("other#work".into()),
            ..rows[folded_ixs[2]].clone()
        });
        let (_, _, total) = compact_fold_geometry(&rows, &heights, &work_id, folded_ixs[1]);
        assert_eq!(total, 600.0);
    }

    #[test]
    fn compact_body_height_tweens_from_seeded_height_to_target() {
        let now = Instant::now();
        let opening = FoldState {
            open: Some(true),
            from: 0.0,
            toggled_at: Some(now),
            ..Default::default()
        };
        assert_eq!(compact_body_height(opening, 300.0, false, now), 0.0);
        let mid = compact_body_height(opening, 300.0, false, now + TOOL_FOLD.total() / 2);
        assert!(mid > 150.0, "ease-out runs ahead of linear: {mid}");
        assert!(mid < 300.0);
        let landed = now + TOOL_FOLD.total() + Duration::from_millis(1);
        assert_eq!(compact_body_height(opening, 300.0, false, landed), 300.0);
        assert_eq!(
            compact_body_height(opening, 300.0, true, now),
            300.0,
            "reduced motion jumps straight to the target"
        );

        let closing = FoldState {
            open: Some(false),
            from: 120.0,
            toggled_at: Some(now),
            ..Default::default()
        };
        let mid = compact_body_height(closing, 300.0, false, now + TOOL_FOLD.total() / 2);
        assert!(mid > 0.0 && mid < 120.0, "mid-close: {mid}");
        assert_eq!(compact_body_height(closing, 300.0, false, landed), 0.0);
    }

    #[gpui::test]
    fn compact_fold_keeps_body_mounted_through_the_close_tween(cx: &mut gpui::TestAppContext) {
        let mut handle = None;
        with_tool_group_navigation(cx, |state, transcript, cx| {
            state.update(cx, |state, _| {
                state.transcript = vec![assistant(
                    "a1",
                    MessageStatus::Complete,
                    vec![
                        reasoning_part("r0", "thinking"),
                        tool_part("t1", "ls"),
                        text_part("r0", "the reply"),
                    ],
                )];
                state.transcript_revision += 1;
            });
            transcript.update(cx, |this, cx| {
                this.compact_mode = true;
                this.last_source = None;
                this.sync(cx);
            });
            let work_id: SharedString = "a1#work".into();
            let folded = |this: &Transcript| {
                this.rows
                    .iter()
                    .filter(|row| row.compact_fold.is_some())
                    .count()
            };
            transcript.update(cx, |this, _| {
                assert_eq!(folded(this), 0, "collapsed fold mounts no body rows")
            });
            transcript.update(cx, |this, cx| {
                this.toggle_fold(work_id.clone(), 0.0, false, cx);
                assert_eq!(this.folds[&work_id].open, Some(true));
                assert_eq!(this.folds[&work_id].from, 0.0);
                assert!(folded(this) > 0, "opening mounts the body rows");

                for row in this.rows.iter().filter(|row| row.compact_fold.is_some()) {
                    this.compact_fold_heights
                        .insert(row.id.clone(), Rc::new(Cell::new(100.0)));
                }
                let total = 100.0 * folded(this) as f32;
                this.folds.get_mut(&work_id).unwrap().toggled_at =
                    Some(Instant::now() - FOLD_TWEEN_WINDOW);
                this.toggle_fold(work_id.clone(), 0.0, false, cx);
                assert_eq!(this.folds[&work_id].open, Some(false));
                assert_eq!(
                    this.folds[&work_id].from, total,
                    "closing tweens from the body's measured height"
                );
                assert!(
                    folded(this) > 0,
                    "the body stays mounted through the close tween"
                );
                assert!(this.compact_fold_settle.is_some());

                this.folds.get_mut(&work_id).unwrap().toggled_at =
                    Some(Instant::now() - TOOL_FOLD.total() / 2);
                this.toggle_fold(work_id.clone(), 0.0, false, cx);
                let from = this.folds[&work_id].from;
                let expected = motion::lerp(total, 0.0, TOOL_FOLD.curve.eval(0.5));
                assert!(
                    (from - expected).abs() < 1.0,
                    "reversal resumes from the in-flight budget: {from} ≈ {expected}"
                );
                assert_eq!(this.folds[&work_id].open, Some(true));
            });

            transcript.update(cx, |this, cx| {
                this.toggle_fold(work_id.clone(), 0.0, false, cx);
                assert!(folded(this) > 0);
                this.folds.get_mut(&work_id).unwrap().toggled_at =
                    Some(Instant::now() - FOLD_TWEEN_WINDOW - Duration::from_millis(50));
            });
            handle = Some(transcript);
        });
        let transcript = handle.unwrap();
        cx.executor()
            .advance_clock(FOLD_TWEEN_WINDOW + Duration::from_millis(100));
        cx.run_until_parked();
        transcript.update(cx, |this, _| {
            let folded = this
                .rows
                .iter()
                .filter(|row| row.compact_fold.is_some())
                .count();
            assert_eq!(folded, 0, "the settle sweep drops closed rows")
        });
    }

    fn thought_of(text: &str) -> Vec<Vec<InlineRun>> {
        thought_lines(&parse_full(text))
    }

    fn line_chars(line: &[InlineRun]) -> usize {
        line.iter().map(|r| r.text.chars().count()).sum()
    }

    fn line_string(line: &[InlineRun]) -> String {
        line.iter().map(|r| r.text.as_str()).collect()
    }

    #[test]
    fn codex_summary_paragraphs_render_as_separate_styled_lines() {
        let lines = thought_of("**Implementing file badges**\n\n**Preparing fixture screenshots**");
        assert_eq!(
            lines
                .iter()
                .map(|line| line_string(line))
                .collect::<Vec<_>>(),
            [
                "Implementing file badges",
                "",
                "Preparing fixture screenshots"
            ]
        );
        for ix in [0, 2] {
            assert!(
                lines[ix]
                    .iter()
                    .filter(|run| !run.text.is_empty())
                    .all(|run| run.style.bold)
            );
        }
    }

    #[test]
    fn thought_wrap_is_word_aware_and_bounded() {
        let lines = thought_of("one two three");
        assert_eq!(lines.len(), 1);
        assert_eq!(line_string(&lines[0]), "one two three");
        let long = "word ".repeat(200);
        let lines = thought_of(&long);
        assert!(lines.iter().all(|l| line_chars(l) <= THOUGHT_WRAP_COLS));
        assert!(lines.len() > 5);
        let pathological = "x".repeat(300);
        let lines = thought_of(&pathological);
        assert!(lines.iter().all(|l| line_chars(l) <= THOUGHT_WRAP_COLS));

        let glued = format!("{} **bold**tail", "word ".repeat(30));
        let lines = thought_of(&glued);
        let joined: Vec<String> = lines.iter().map(|l| line_string(l)).collect();
        assert!(joined.iter().any(|l| l.ends_with("boldtail")), "{joined:?}");
    }

    #[test]
    fn thought_markdown_styles_instead_of_literal_markers() {
        let lines = thought_of("**Planning rollback** then *checking* `parse` [docs](https://d)");
        assert_eq!(lines.len(), 1);
        let flat = line_string(&lines[0]);
        assert!(
            !flat.contains('*') && !flat.contains('`') && !flat.contains('['),
            "{flat}"
        );
        let line = &lines[0];
        assert!(
            line.iter()
                .any(|r| r.style.bold && r.text.contains("Planning rollback")),
            "bold run survives: {line:?}"
        );
        assert!(
            line.iter()
                .any(|r| r.style.italic && r.text.contains("checking"))
        );
        assert!(
            line.iter()
                .any(|r| r.style.code && r.text.contains("parse"))
        );
        assert!(
            line.iter()
                .any(|r| r.style.link.is_some() && r.text.contains("docs"))
        );
    }

    #[test]
    fn thought_math_keeps_its_delimiters_as_code() {
        let lines = thought_of(r"so $x_1 + y$ holds");
        assert_eq!(line_string(&lines[0]), r"so $x_1 + y$ holds");
        assert!(
            lines[0]
                .iter()
                .any(|r| r.style.code && !r.style.math && r.text.trim_end() == r"$x_1 + y$"),
            "{:?}",
            lines[0]
        );
    }

    #[test]
    fn thought_blocks_flatten_structurally() {
        let lines = thought_of("# Head\n\npara\n\n- one\n- two\n\n```rust\nlet x = 1;\n```");
        let flat: Vec<String> = lines.iter().map(|l| line_string(l)).collect();

        assert!(
            lines[0]
                .iter()
                .any(|r| r.style.bold && r.text.contains("Head"))
        );

        assert_eq!(flat[1], "");
        assert_eq!(flat[2], "para");
        assert_eq!(flat[4], "• one");
        assert_eq!(flat[5], "• two");

        assert!(
            lines
                .last()
                .unwrap()
                .iter()
                .any(|r| r.style.code && r.text == "let x = 1;"),
            "{flat:?}"
        );
    }

    fn tool_part(id: &str, command: &str) -> MessagePart {
        MessagePart::Tool {
            id: id.into(),
            call: ToolCall::Exec {
                command: command.into(),
            },
            is_error: false,
            resolved: true,
            output: None,
            diff: None,
            output_ref: None,
            output_bytes: None,
            diff_ref: None,
            diff_stats: None,
            subagent_ref: None,
            subagent_status: None,
            subagent_tail: None,
        }
    }

    const MD: &str = "# Title\n\npara one\n\n```rust\nlet x = 1;\n```";

    #[test]
    fn live_entry_splits_per_block_with_id_continuity() {
        let live = assistant("m1", MessageStatus::Streaming, vec![text_part("t0", MD)]);
        let live_rows = rows_for_entry(&live, false, false, &mut parse);
        assert_eq!(live_rows.len(), 3, "one live row per top-level block");
        assert!(
            live_rows
                .iter()
                .all(|r| matches!(r.kind, RowKind::LiveMarkdown { .. }))
        );
        assert_eq!(live_rows[0].id.as_ref(), "m1#t0.0");
        assert_eq!(live_rows[2].id.as_ref(), "m1#t0.2");

        let done = assistant("m1", MessageStatus::Complete, vec![text_part("t0", MD)]);
        let done_rows = rows_for_entry(&done, false, false, &mut parse);
        assert_eq!(done_rows.len(), 3, "three top-level blocks");

        for (live, done) in live_rows.iter().zip(&done_rows) {
            assert_eq!(live.id, done.id);

            assert_ne!(live.version, done.version);
        }
        assert!(matches!(
            done_rows[0].kind,
            RowKind::Markdown { block_ix: 0, .. }
        ));
    }

    #[test]
    fn live_commit_changes_only_tail_row_versions() {
        let t1 = "para one\n\npara two\n\npara three";
        let t2 = "para one\n\npara two\n\npara three grows here";
        let live1 = assistant("m1", MessageStatus::Streaming, vec![text_part("t0", t1)]);
        let live2 = assistant("m1", MessageStatus::Streaming, vec![text_part("t0", t2)]);
        let r1 = rows_for_entry(&live1, false, false, &mut parse);
        let r2 = rows_for_entry(&live2, false, false, &mut parse);
        assert_eq!(r1.len(), 3);
        assert_eq!(r2.len(), 3);
        assert_eq!(r1[0].version, r2[0].version, "settled block untouched");
        assert_eq!(r1[1].version, r2[1].version, "settled block untouched");
        assert_ne!(r1[2].version, r2[2].version, "tail block respliced");
        assert_eq!(diff_rows(&r1, &r2), Some((2..3, 1)));
    }

    #[test]
    fn split_sibling_gaps_match_live_internal_spacing() {
        let done = assistant(
            "m1",
            MessageStatus::Complete,
            vec![
                text_part("t0", MD),
                tool_part("a", "ls"),
                text_part("t1", "tail para"),
            ],
        );
        let rows = rows_for_entry(&done, false, false, &mut parse);

        assert_eq!(rows.len(), 5);

        assert_eq!(top_gap_for(Some(&rows[0]), &rows[1]), render::MD_BLOCK_GAP);
        assert_eq!(top_gap_for(Some(&rows[1]), &rows[2]), render::MD_BLOCK_GAP);

        assert_eq!(top_gap_for(Some(&rows[2]), &rows[3]), Theme::SPACE_MD);
        assert_eq!(top_gap_for(Some(&rows[3]), &rows[4]), Theme::SPACE_MD);

        assert_eq!(top_gap_for(None, &rows[0]), Theme::SPACE_LG);
    }

    #[test]
    fn consecutive_tools_fold_into_groups_between_text() {
        let entry = assistant(
            "m2",
            MessageStatus::Complete,
            vec![
                text_part("t0", "before"),
                tool_part("a", "ls"),
                tool_part("b", "pwd"),
                text_part("t1", "after"),
                tool_part("c", "make"),
            ],
        );
        let rows = rows_for_entry(&entry, false, false, &mut parse);
        let ids: Vec<&str> = rows.iter().map(|r| r.id.as_ref()).collect();
        assert_eq!(ids, ["m2#t0.0", "m2#g0", "m2#t1.0", "m2#g1"]);
        let RowKind::ToolGroup { tools, .. } = &rows[1].kind else {
            panic!("group expected")
        };
        assert_eq!(tools.len(), 2);
        assert!(rows[0].turn_start && !rows[1].turn_start);
    }

    fn agent_part(id: &str, description: &str) -> MessagePart {
        MessagePart::Tool {
            id: id.into(),
            call: ToolCall::Unknown {
                name: format!("Agent: {description}"),
                input: Some(serde_json::json!({ "description": description })),
            },
            is_error: false,
            resolved: true,
            output: None,
            diff: None,
            output_ref: None,
            output_bytes: None,
            diff_ref: None,
            diff_stats: None,
            subagent_ref: Some(format!("chat--sub--{id}")),
            subagent_status: Some(SubagentStatus::Running),
            subagent_tail: None,
        }
    }

    #[test]
    fn agent_calls_split_out_of_ordinary_tool_groups() {
        let entry = assistant(
            "m-agent",
            MessageStatus::Complete,
            vec![
                text_part("t0", "before"),
                tool_part("a", "ls"),
                tool_part("b", "pwd"),
                agent_part("s1", "Map URL import ingest path"),
                tool_part("c", "make"),
                agent_part("s2", "Audit the fold path"),
                agent_part("s3", "Verify the commit cadence"),
                text_part("t1", "after"),
            ],
        );
        let rows = rows_for_entry(&entry, false, false, &mut parse);
        let ids: Vec<&str> = rows.iter().map(|r| r.id.as_ref()).collect();
        assert_eq!(
            ids,
            [
                "m-agent#t0.0",
                "m-agent#g0",
                "m-agent#g1",
                "m-agent#g2",
                "m-agent#g3",
                "m-agent#t1.0",
            ]
        );

        let RowKind::ToolGroup {
            tools, auto_open, ..
        } = &rows[1].kind
        else {
            panic!("ordinary group expected")
        };
        assert_eq!(tools.len(), 2);
        assert!(tool_group_collapses(tools));
        assert!(!*auto_open);

        let RowKind::ToolGroup { tools, .. } = &rows[2].kind else {
            panic!("agent group expected")
        };
        assert_eq!(tools.len(), 1);
        assert!(!tool_group_collapses(tools));
        assert!(is_agent_tool(&tools[0]));

        let RowKind::ToolGroup { tools, .. } = &rows[3].kind else {
            panic!("ordinary group expected")
        };
        assert_eq!(tools.len(), 1);
        assert!(tool_group_collapses(tools));

        let RowKind::ToolGroup { tools, .. } = &rows[4].kind else {
            panic!("consecutive agents share a group")
        };
        assert_eq!(tools.len(), 2);
        assert!(!tool_group_collapses(tools));
        assert!(tools.iter().all(is_agent_tool));
    }

    #[test]
    fn stray_subagent_ref_on_a_run_chip_stays_an_ordinary_tool() {
        let mut stray = tool_part("b", "git clone …");
        if let MessagePart::Tool {
            subagent_ref,
            subagent_status,
            ..
        } = &mut stray
        {
            *subagent_ref = Some("chat--sub--b".into());
            *subagent_status = Some(SubagentStatus::Done);
        }
        let entry = assistant(
            "m-stray",
            MessageStatus::Complete,
            vec![tool_part("a", "ls"), stray, tool_part("c", "make")],
        );
        let rows = rows_for_entry(&entry, false, false, &mut parse);
        assert_eq!(rows.len(), 1, "one folded group, no agent split");
        let RowKind::ToolGroup { tools, .. } = &rows[0].kind else {
            panic!("tool group expected")
        };
        assert_eq!(tools.len(), 3);
        assert!(tool_group_collapses(tools));
        assert!(tools.iter().all(|t| !is_agent_tool(t)));
        assert!(tools.iter().all(|t| !is_spawn_link(t)));
    }

    #[test]
    fn lone_completed_agent_stays_uncollapsed() {
        let entry = assistant(
            "m-lone",
            MessageStatus::Complete,
            vec![agent_part("s1", "scan repo")],
        );
        let rows = rows_for_entry(&entry, false, false, &mut parse);
        assert_eq!(rows.len(), 1);
        let RowKind::ToolGroup {
            tools, auto_open, ..
        } = &rows[0].kind
        else {
            panic!("agent group expected")
        };
        assert_eq!(tools.len(), 1);
        assert!(!tool_group_collapses(tools), "no 'Called 1 tool' wrap");
        assert!(
            !*auto_open,
            "auto_open is a streaming flag; agent rows ignore it at paint"
        );
    }

    #[test]
    fn pre_spawn_agent_name_is_enough_to_split() {
        let mut part = agent_part("s1", "scan repo");
        if let MessagePart::Tool {
            subagent_ref,
            subagent_status,
            ..
        } = &mut part
        {
            *subagent_ref = None;
            *subagent_status = None;
        }
        let entry = assistant(
            "m-pre",
            MessageStatus::Complete,
            vec![tool_part("a", "ls"), part],
        );
        let rows = rows_for_entry(&entry, false, false, &mut parse);
        assert_eq!(rows.len(), 2);
        let RowKind::ToolGroup { tools, .. } = &rows[0].kind else {
            panic!()
        };
        assert!(tool_group_collapses(tools));
        let RowKind::ToolGroup { tools, .. } = &rows[1].kind else {
            panic!()
        };
        assert!(!tool_group_collapses(tools));
        assert!(is_agent_call(&tools[0].call));
    }

    #[gpui::test]
    fn compact_spawn_fold_fits_every_card(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            gpui_base::init(cx);
            cx.set_global(Theme::dark());
            crate::settings::init(crate::settings::UiSettings::default(), dir.path(), cx);
        });
        struct SpawnFold {
            transcript: Entity<Transcript>,
            row: Row,
        }
        impl Render for SpawnFold {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let RowKind::ToolGroup {
                    tools,
                    summary,
                    auto_open,
                    worked_secs,
                    compact_shell,
                } = &self.row.kind
                else {
                    unreachable!()
                };
                let group = self.transcript.update(cx, |this, cx| {
                    this.render_tool_group(
                        &self.row.id,
                        tools,
                        summary,
                        *auto_open,
                        *worked_secs,
                        *compact_shell,
                        &Theme::dark(),
                        cx,
                    )
                });
                div()
                    .w(px(700.0))
                    .child(div().debug_selector(|| "spawn-fold".into()).child(group))
            }
        }

        for (compact, count) in [true, false]
            .into_iter()
            .flat_map(|compact| [1, 4, 5, 12].map(|count| (compact, count)))
        {
            let mut parts = vec![
                reasoning_part("r0", "planning the search"),
                text_part("t0", "Launching searches in parallel."),
            ];
            parts.extend((1..=count).map(|i| agent_part(&format!("s{i}"), &format!("Search {i}"))));
            let entry = assistant("m-spawn", MessageStatus::Streaming, parts);

            let row = rows_for_entry(&entry, false, compact, &mut parse)
                .into_iter()
                .find(|row| {
                    row.compact_fold.is_some() == compact
                        && matches!(&row.kind, RowKind::ToolGroup { tools, .. }
                            if tools.len() == count && tools.iter().all(is_spawn_link))
                })
                .expect("the spawn group has a row");
            let state = cx.new(|_| AppState::new());
            let transcript = cx.new(|cx| Transcript::new(state, cx));
            transcript.update(cx, |this, _| this.compact_mode = compact);
            let opened: Rc<RefCell<Vec<String>>> = Rc::default();
            cx.update(|cx| {
                let opened = opened.clone();
                cx.subscribe(&transcript, move |_, event: &TranscriptEvent, _| {
                    if let TranscriptEvent::OpenSubagent { doc_id, .. } = event {
                        opened.borrow_mut().push(doc_id.clone());
                    }
                })
                .detach();
            });
            let row_id = row.id.clone();
            let (_fixture, window) = cx.add_window_view(|_, _| SpawnFold {
                transcript: transcript.clone(),
                row,
            });
            window.update(|window, cx| window.draw(cx).clear());

            let fold = window.debug_bounds("spawn-fold").expect("the fold painted");
            let cards: Vec<Bounds<Pixels>> = (0..count)
                .map(|ix| {
                    let selector: &'static str =
                        Box::leak(format!("{row_id}#s{ix}").into_boxed_str());
                    window
                        .debug_bounds(selector)
                        .unwrap_or_else(|| panic!("spawn card {ix} painted"))
                })
                .collect();
            for (ix, card) in cards.iter().enumerate() {
                assert!(
                    card.bottom() <= fold.bottom(),
                    "compact {compact}, {count} spawns: card {ix} ends at {:?}, but the fold clips at {:?}",
                    card.bottom(),
                    fold.bottom(),
                );
            }

            window.simulate_click(cards[count - 1].center(), gpui::Modifiers::default());
            assert_eq!(opened.borrow().as_slice(), [format!("chat--sub--s{count}")]);
        }
    }

    #[test]
    fn trailing_group_auto_opens_only_while_streaming() {
        let parts = vec![text_part("t0", "hi"), tool_part("a", "ls")];
        let streaming = assistant("m3", MessageStatus::Streaming, parts.clone());
        let rows = rows_for_entry(&streaming, false, false, &mut parse);
        let RowKind::ToolGroup { auto_open, .. } = rows[1].kind else {
            panic!()
        };
        assert!(auto_open, "trailing group opens while streaming");

        let complete = assistant("m3", MessageStatus::Complete, parts);
        let rows = rows_for_entry(&complete, false, false, &mut parse);
        let RowKind::ToolGroup { auto_open, .. } = rows[1].kind else {
            panic!()
        };
        assert!(!auto_open);

        let mid = assistant(
            "m4",
            MessageStatus::Streaming,
            vec![tool_part("a", "ls"), text_part("t0", "hi")],
        );
        let rows = rows_for_entry(&mid, false, false, &mut parse);
        let RowKind::ToolGroup { auto_open, .. } = rows[0].kind else {
            panic!()
        };
        assert!(!auto_open);
    }

    #[test]
    fn user_rows_and_echo_versions() {
        let mut entry = assistant("u1", MessageStatus::Complete, vec![]);
        entry.role = MessageRole::User;
        entry.status = None;
        entry.parts = vec![text_part("t0", "hello")];
        let confirmed = rows_for_entry(&entry, false, false, &mut parse);
        let echoed = rows_for_entry(&entry, true, false, &mut parse);
        assert_eq!(confirmed.len(), 1);
        assert_eq!(confirmed[0].id, echoed[0].id);

        assert_ne!(confirmed[0].version, echoed[0].version);
        assert!(matches!(
            &echoed[0].kind,
            RowKind::User { pending: true, .. }
        ));
    }

    #[cfg(target_os = "linux")]
    mod user_fold_scroll {
        use super::*;

        fn with_transcript(test: impl FnOnce(&mut Transcript, &mut Context<Transcript>) + 'static) {
            gpui_platform::headless().run(move |cx| {
                let state = cx.new(|_| AppState::new());
                let transcript = cx.new(|cx| Transcript::new(state, cx));
                transcript.update(cx, test);

                cx.spawn(async move |cx| {
                    cx.update(|cx| cx.quit());
                })
                .detach();
            });
        }

        struct CachedTranscript(Entity<Transcript>);

        impl Render for CachedTranscript {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                self.0
                    .clone()
                    .cached(gpui::StyleRefinement::default().size_full())
            }
        }

        fn with_window(
            test: impl FnOnce(Entity<Transcript>, gpui::WindowHandle<CachedTranscript>, &mut gpui::App)
            + 'static,
        ) {
            gpui_platform::headless().run(move |cx| {
                cx.set_global(Theme::dark());
                let state = cx.new(|_| AppState::new());
                let window = cx
                    .open_window(
                        gpui::WindowOptions {
                            window_bounds: Some(gpui::WindowBounds::Windowed(Bounds::new(
                                Point::default(),
                                gpui::size(px(1000.0), px(800.0)),
                            ))),
                            ..Default::default()
                        },
                        |_, cx| {
                            let transcript = cx.new(|cx| Transcript::new(state, cx));
                            cx.new(|_| CachedTranscript(transcript))
                        },
                    )
                    .unwrap();
                let transcript = window.entity(cx).unwrap().read(cx).0.clone();
                test(transcript, window, cx);
                cx.spawn(async move |cx| {
                    cx.update(|cx| cx.quit());
                })
                .detach();
            });
        }

        fn draw(window: gpui::WindowHandle<CachedTranscript>, cx: &mut gpui::App) {
            cx.update_window(window.into(), |_, window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            })
            .unwrap();
        }

        #[test]
        fn conversation_width_reflows_streaming_text_without_restarting_animations() {
            with_window(|transcript, window, cx| {
                let dir = tempfile::tempdir().unwrap();
                crate::settings::init(Default::default(), dir.path(), cx);
                let text = "Streaming content should wrap at the configured conversation width. "
                    .repeat(80);
                let mut entries = vec![assistant(
                    "reply",
                    MessageStatus::Streaming,
                    vec![text_part("body", &text)],
                )];
                transcript.update(cx, |this, cx| {
                    feed(this, entries.clone(), cx);
                    this.rail_enabled = false;
                    this.pinned = false;
                    this.list.scroll_to(ListOffset {
                        item_ix: 0,
                        offset_in_item: px(0.0),
                    });
                });
                draw(window, cx);
                let original_veil =
                    transcript.read(cx).veils[&SharedString::from("reply#body.0")].clone();
                crate::settings::set_transcript_width(560.0, cx);
                draw(window, cx);
                let narrow = transcript
                    .read(cx)
                    .list
                    .bounds_for_item(0)
                    .unwrap()
                    .size
                    .height;
                crate::settings::set_transcript_width(1200.0, cx);
                draw(window, cx);
                let this = transcript.read(cx);
                let wide = this.list.bounds_for_item(0).unwrap().size.height;
                assert!(
                    wide < narrow,
                    "width change must remeasure wrapped rows: {wide:?} vs {narrow:?}"
                );
                assert!(Rc::ptr_eq(
                    &original_veil,
                    &this.veils[&SharedString::from("reply#body.0")]
                ));
                assert!(!this.pinned);
                assert_eq!(this.list.logical_scroll_top().item_ix, 0);
                assert!(this.list.logical_scroll_top().offset_in_item.abs() <= px(1.0));
                let bounds = render::selection_test_bounds("reply#body.0:0");
                assert!(
                    bounds.size.width <= px(904.0),
                    "content must fit a 1000px viewport with 48px gutters"
                );
                entries[0].parts.push(tool_part("live-tool", "pwd"));
                transcript.update(cx, |this, cx| {
                    feed(this, entries, cx);
                    assert!(
                        this.tool_group_reveals[&SharedString::from("reply#g0")].starts[0]
                            .is_some()
                    );
                    this.pinned = true;
                    this.list.scroll_to(ListOffset {
                        item_ix: this.list.item_count(),
                        offset_in_item: px(0.0),
                    });
                });
                crate::settings::set_transcript_width(560.0, cx);
                for _ in 0..80 {
                    tick(&transcript, window, cx);
                }
                assert!(transcript.read(cx).distance_from_bottom() <= 1.0);
            });
        }

        #[test]
        fn replay_keeps_unpainted_opening_text_seeded_and_new_text_live() {
            with_window(|transcript, window, cx| {
                let history = vec![assistant(
                    "reply",
                    MessageStatus::Streaming,
                    vec![text_part("body", "historial fuera de pantalla")],
                )];
                transcript.update(cx, |this, cx| {
                    this.state.update(cx, |state, cx| {
                        state.select_chat(Some("chat".into()), cx);
                        state
                            .receive_transcript_update(
                                space_doc::TranscriptUpdate {
                                    frame: space_doc::TranscriptFrame::reset(&history),
                                    context_usage: None,
                                    replay_baseline: Some(space_doc::TranscriptBaseline::capture(
                                        &history,
                                    )),
                                },
                                cx,
                            )
                            .unwrap();
                    });
                    this.sync(cx);
                    assert!(this.veils.is_empty(), "opening text has not been painted");
                });
                let recovered = assistant(
                    "recovered",
                    MessageStatus::Complete,
                    vec![text_part("old", "otro bloque histórico")],
                );
                let mut next = history.clone();
                next[0].parts.push(text_part("fresh", "texto en vivo"));
                next.push(recovered.clone());
                let mut cutoff = history.clone();
                cutoff.push(recovered);
                transcript.update(cx, |this, cx| {
                    this.state.update(cx, |state, cx| {
                        state
                            .receive_transcript_update(
                                space_doc::TranscriptUpdate {
                                    frame: space_doc::diff_transcript(&history, &next),
                                    context_usage: None,

                                    replay_baseline: Some(space_doc::TranscriptBaseline::capture(
                                        &cutoff,
                                    )),
                                },
                                cx,
                            )
                            .unwrap();
                    });
                    this.sync(cx);
                });
                cx.update_window(window.into(), |_, window, cx| {
                    transcript.update(cx, |this, cx| {
                        let _ = this.render_row(0, window, cx);
                        let _ = this.render_row(1, window, cx);
                        let old = &this.veils[&SharedString::from("reply#body.0")];
                        assert!(
                            old.borrow_mut()
                                .advance(0, "historial fuera de pantalla", Instant::now())
                                .is_empty()
                        );
                        let fresh = &this.veils[&SharedString::from("reply#fresh.0")];
                        let spans = fresh
                            .borrow_mut()
                            .advance(0, "texto en vivo", Instant::now());
                        assert_eq!(spans.len(), 1);
                        assert_eq!(spans[0].0, 0.."texto en vivo".len());
                    });
                })
                .unwrap();
            });
        }

        #[test]
        fn replay_text_prefix_is_visible_while_coalesced_live_suffix_fades() {
            with_window(|transcript, window, cx| {
                let history = vec![assistant(
                    "reply",
                    MessageStatus::Streaming,
                    vec![text_part("body", "café histórico")],
                )];
                let live = vec![assistant(
                    "reply",
                    MessageStatus::Streaming,
                    vec![text_part("body", "café histórico y nuevo\n\nOtro párrafo")],
                )];
                transcript.update(cx, |this, cx| {
                    this.state.update(cx, |state, cx| {
                        state.select_chat(Some("chat".into()), cx);
                        state
                            .receive_transcript_update(
                                space_doc::TranscriptUpdate {
                                    frame: space_doc::TranscriptFrame::reset(&history),
                                    context_usage: None,
                                    replay_baseline: Some(space_doc::TranscriptBaseline::capture(
                                        &history,
                                    )),
                                },
                                cx,
                            )
                            .unwrap();
                        state
                            .receive_transcript_update(
                                space_doc::TranscriptUpdate {
                                    frame: space_doc::diff_transcript(&history, &live),
                                    context_usage: None,
                                    replay_baseline: None,
                                },
                                cx,
                            )
                            .unwrap();
                    });
                    this.sync(cx);
                });
                cx.update_window(window.into(), |_, window, cx| {
                    transcript.update(cx, |this, cx| {
                        let _ = this.render_row(0, window, cx);
                        let _ = this.render_row(1, window, cx);
                        let first = &this.veils[&SharedString::from("reply#body.0")];
                        let spans =
                            first
                                .borrow_mut()
                                .advance(0, "café histórico y nuevo", Instant::now());
                        assert_eq!(spans.len(), 1);
                        assert_eq!(
                            spans[0].0,
                            "café histórico".len().."café histórico y nuevo".len()
                        );
                        let second = &this.veils[&SharedString::from("reply#body.1")];
                        let spans = second
                            .borrow_mut()
                            .advance(1, "Otro párrafo", Instant::now());
                        assert_eq!(spans.len(), 1);
                        assert_eq!(spans[0].0, 0.."Otro párrafo".len());
                    });
                })
                .unwrap();
                let veil = transcript.read(cx).veils[&SharedString::from("reply#body.0")].clone();

                let recovered = assistant(
                    "other",
                    MessageStatus::Complete,
                    vec![text_part("body", "otra respuesta histórica")],
                );
                let mut next = live.clone();
                next.push(recovered.clone());
                let mut next_history = history.clone();
                next_history.push(recovered);
                transcript.update(cx, |this, cx| {
                    this.state.update(cx, |state, cx| {
                        state
                            .receive_transcript_update(
                                space_doc::TranscriptUpdate {
                                    frame: space_doc::diff_transcript(&live, &next),
                                    context_usage: None,
                                    replay_baseline: Some(space_doc::TranscriptBaseline::capture(
                                        &next_history,
                                    )),
                                },
                                cx,
                            )
                            .unwrap();
                    });
                    this.sync(cx);
                    assert!(Rc::ptr_eq(
                        &veil,
                        &this.veils[&SharedString::from("reply#body.0")]
                    ));
                });
            });
        }

        #[test]
        fn text_streamed_under_reduced_motion_does_not_fade_in_when_motion_resumes() {
            fn render_rows(
                transcript: &Entity<Transcript>,
                window: gpui::WindowHandle<CachedTranscript>,
                cx: &mut gpui::App,
            ) {
                cx.update_window(window.into(), |_, window, cx| {
                    transcript.update(cx, |this, cx| {
                        for ix in 0..this.list.item_count() {
                            let _ = this.render_row(ix, window, cx);
                        }
                    });
                })
                .unwrap();
            }
            fn streaming(text: &str) -> Vec<SessionMessageEntry> {
                vec![
                    prompt("ask"),
                    assistant(
                        "reply",
                        MessageStatus::Streaming,
                        vec![text_part("body", text)],
                    ),
                ]
            }
            with_window(|transcript, window, cx| {
                let body = SharedString::from("reply#body.0");

                transcript.update(cx, |this, cx| feed(this, vec![prompt("ask")], cx));
                render_rows(&transcript, window, cx);

                cx.set_reduce_motion(true);
                transcript.update(cx, |this, cx| feed(this, streaming("uno"), cx));
                render_rows(&transcript, window, cx);
                assert!(!transcript.read(cx).veils.contains_key(&body));
                cx.set_reduce_motion(false);
                render_rows(&transcript, window, cx);
                let veil = transcript.read(cx).veils[&body].clone();
                assert!(
                    veil.borrow_mut()
                        .advance(0, "uno", Instant::now())
                        .is_empty(),
                    "text painted under reduced motion must not dissolve in"
                );

                cx.set_reduce_motion(true);
                transcript.update(cx, |this, cx| feed(this, streaming("uno dos"), cx));
                render_rows(&transcript, window, cx);
                cx.set_reduce_motion(false);
                render_rows(&transcript, window, cx);
                let veil = transcript.read(cx).veils[&body].clone();
                assert!(
                    veil.borrow_mut()
                        .advance(0, "uno dos", Instant::now())
                        .is_empty(),
                    "text streamed while paused is already on screen"
                );
                let spans = veil.borrow_mut().advance(0, "uno dos tres", Instant::now());
                assert_eq!(spans.len(), 1);
                assert_eq!(spans[0].0, "uno dos".len().."uno dos tres".len());
            });
        }

        #[test]
        fn replay_growth_snaps_only_when_following_the_tail() {
            with_window(|transcript, window, cx| {
                let entries: Vec<_> = (0..30).map(|ix| prompt(&format!("prompt-{ix}"))).collect();
                transcript.update(cx, |this, cx| feed(this, entries.clone(), cx));
                draw(window, cx);
                let mut updated = entries;
                for pinned in [false, true] {
                    transcript.update(cx, |this, cx| {
                        this.pinned = pinned;
                        this.list.scroll_to(ListOffset {
                            item_ix: 5,
                            offset_in_item: px(12.0),
                        });
                        this.spring_kick = true;
                        updated.push(prompt(&format!("history-{}", updated.len())));
                        this.state.update(cx, |state, cx| {
                            let frame = space_doc::diff_transcript(&state.transcript, &updated);
                            state
                                .receive_transcript_update(
                                    space_doc::TranscriptUpdate {
                                        frame,
                                        context_usage: None,
                                        replay_baseline: Some(
                                            space_doc::TranscriptBaseline::capture(&updated),
                                        ),
                                    },
                                    cx,
                                )
                                .unwrap();
                        });
                        this.sync(cx);
                        if !pinned {
                            let offset = this.list.logical_scroll_top();
                            assert_eq!(offset.item_ix, 5);
                            assert_eq!(offset.offset_in_item, px(12.0));
                        } else {
                            assert!(!this.spring_kick, "history must not start a scroll chase");
                        }
                    });
                    draw(window, cx);
                    if pinned {
                        assert!(transcript.read(cx).distance_from_bottom() <= 0.5);
                    }
                }
            });
        }

        #[test]
        fn runway_short_chat_glides_from_its_bottom_aligned_position() {
            with_window(|transcript, window, cx| {
                transcript.update(cx, |this, cx| {
                    this.rows = vec![viewport_row("prompt", "prompt")];
                    this.list.reset(1);
                    this.rail_enabled = false;
                    cx.notify();
                });
                draw(window, cx);
                transcript.update(cx, |this, cx| {
                    this.on_own_send("chat".into(), "prompt".into(), cx)
                });
                draw(window, cx);
                let mut previous = transcript.read(cx).list.bounds_for_item(0).unwrap().top();
                assert!(previous > px(400.0));
                for _ in 0..80 {
                    transcript.update(cx, |this, cx| {
                        this.own_turn_last_tick = Some(Instant::now() - Duration::from_millis(17));
                        this.step_own_turn(cx);
                    });
                    draw(window, cx);
                    let top = transcript.read(cx).list.bounds_for_item(0).unwrap().top();
                    assert!(top <= previous + px(0.5), "glide reversed");
                    assert!(
                        previous - top < px(150.0),
                        "glide jumped: {previous:?} -> {top:?}"
                    );
                    previous = top;
                }
                assert!(previous.abs() < px(1.0));
            });
        }

        fn append_runway_rows(this: &mut Transcript, count: usize, cx: &mut Context<Transcript>) {
            let old_last = this.rows.len() - 1;
            let mut rows = this.rows.clone();
            for ix in 0..count {
                rows.push(viewport_row(&format!("reply-{}", old_last + ix), "reply"));
            }

            this.list.splice(this.rows.len()..this.rows.len(), count);
            this.rows = rows;
            this.list.remeasure_items(old_last..old_last + 1);
            this.remeasure_last_row();
            this.own_turn_kick = true;
            cx.notify();
        }

        #[test]
        fn runway_append_consumes_space_before_the_first_paint() {
            with_window(|transcript, window, cx| {
                transcript.update(cx, |this, cx| {
                    this.rows = vec![viewport_row("prompt", "prompt")];
                    this.list.reset(1);
                    this.rail_enabled = false;
                    this.on_own_send("chat".into(), "prompt".into(), cx);
                    this.list.scroll_to(ListOffset::default());
                });
                draw(window, cx);
                transcript.update(cx, |this, cx| this.step_own_turn(cx));
                draw(window, cx);
                let before = transcript.read(cx).list.max_offset_for_scrollbar().y;
                transcript.update(cx, |this, cx| append_runway_rows(this, 3, cx));
                draw(window, cx);
                let after = transcript.read(cx).list.max_offset_for_scrollbar().y;
                assert!(
                    (after - before).abs() <= px(1.0),
                    "append exposed blank scroll space: {before:?} -> {after:?}"
                );
            });
        }

        fn feed(
            this: &mut Transcript,
            entries: Vec<SessionMessageEntry>,
            cx: &mut Context<Transcript>,
        ) {
            this.state.update(cx, |state, _| {
                state.selected_chat = Some("chat".into());
                state.transcript_replayed = true;
                state.transcript = entries;
                state.transcript_revision += 1;
            });
            this.sync(cx);
        }

        fn prompt(id: &str) -> SessionMessageEntry {
            let mut entry = assistant(
                id,
                MessageStatus::Complete,
                vec![text_part("text", "Please explain this.")],
            );
            entry.role = MessageRole::User;
            entry
        }

        fn tick(
            transcript: &Entity<Transcript>,
            window: gpui::WindowHandle<CachedTranscript>,
            cx: &mut gpui::App,
        ) {
            transcript.update(cx, |this, cx| {
                this.own_turn_last_tick = Some(Instant::now() - Duration::from_millis(17));
                this.spring_last_tick = Some(Instant::now() - Duration::from_millis(17));
                if this.own_turn.is_some() {
                    this.step_own_turn(cx);
                }
                if this.pinned {
                    this.step_spring(cx);
                }
            });
            draw(window, cx);
        }

        fn wheel(window: gpui::WindowHandle<CachedTranscript>, delta: f32, cx: &mut gpui::App) {
            cx.update_window(window.into(), |_, window, cx| {
                window.dispatch_event(
                    gpui::PlatformInput::ScrollWheel(gpui::ScrollWheelEvent {
                        position: gpui::point(px(500.0), px(400.0)),
                        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(delta))),
                        ..Default::default()
                    }),
                    cx,
                );
            })
            .unwrap();
        }

        #[test]
        fn selecting_live_tail_keeps_anchor_visible_during_a_stream_burst() {
            with_window(|transcript, window, cx| {
                let text = (0..40)
                    .map(|i| format!("Paragraph {i} has selectable response text.\n\n"))
                    .collect::<String>();
                transcript.update(cx, |this, cx| {
                    feed(
                        this,
                        vec![assistant(
                            "reply",
                            MessageStatus::Streaming,
                            vec![text_part("text", &text)],
                        )],
                        cx,
                    );
                    this.rail_enabled = false;
                });
                draw(window, cx);
                let bounds = render::selection_test_bounds("reply#text.39:39");
                let start = bounds.origin + gpui::point(px(1.0), px(8.0));
                cx.update_window(window.into(), |_, window, cx| {
                    window.dispatch_event(
                        gpui::PlatformInput::MouseDown(gpui::MouseDownEvent {
                            button: MouseButton::Left,
                            position: start,
                            click_count: 1,
                            ..Default::default()
                        }),
                        cx,
                    );
                })
                .unwrap();
                assert!(crate::markdown::selection::is_dragging());
                assert!(
                    !transcript.read(cx).pinned,
                    "text mouse-down must release following"
                );
                assert!(
                    !transcript.read(cx).is_glued(),
                    "selection must materialize the viewport"
                );
                transcript.update(cx, |this, cx| {
                    feed(
                        this,
                        vec![assistant(
                            "reply",
                            MessageStatus::Streaming,
                            vec![text_part("text", &(text.clone() + &text))],
                        )],
                        cx,
                    );
                });
                draw(window, cx);
                cx.update_window(window.into(), |_, window, cx| {
                    window.dispatch_event(
                        gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
                            position: start + gpui::point(px(90.0), px(0.0)),
                            pressed_button: Some(MouseButton::Left),
                            ..Default::default()
                        }),
                        cx,
                    );
                })
                .unwrap();
                assert!(
                    crate::markdown::selection::selected_text().is_some(),
                    "streaming must not virtualize the drag anchor before the first move"
                );
                crate::markdown::selection::end_active_drag();
                crate::markdown::selection::clear_if_owner("reply#text.39:39");
            });
        }

        #[test]
        fn active_reply_text_selection_survives_streaming_and_completion() {
            with_window(|transcript, window, cx| {
                transcript.update(cx, |this, cx| {
                    feed(this, vec![prompt("prompt")], cx);
                    this.rail_enabled = false;
                    this.state.update(cx, |state, _| {
                        state.sessions.push(space_proto::Session {
                            last_completed_turn: None,
                            last_turn_outcome: None,
                            terminal_activity: None,
                            running_subagents: 0,
                            background_tasks: Vec::new(),
                            chat_id: "chat".into(),
                            device_id: "test".into(),
                            status: space_proto::SessionStatus::Working,
                            started_at: Some(chrono::Utc::now()),
                            updated_at: chrono::Utc::now(),
                        })
                    });
                    this.on_own_send("chat".into(), "prompt".into(), cx);
                });
                let entries = |status, text: &str| {
                    vec![
                        prompt("prompt"),
                        assistant("reply", status, vec![text_part("text", text)]),
                    ]
                };
                transcript.update(cx, |this, cx| {
                    feed(
                        this,
                        entries(MessageStatus::Streaming, "Selectable response text."),
                        cx,
                    )
                });
                for _ in 0..80 {
                    tick(&transcript, window, cx);
                }
                let bounds = render::selection_test_bounds("reply#text.0:0");
                let start = bounds.origin + gpui::point(px(1.0), px(8.0));
                let end = start + gpui::point(px(90.0), px(0.0));
                cx.update_window(window.into(), |_, window, cx| {
                    window.dispatch_event(
                        gpui::PlatformInput::MouseDown(gpui::MouseDownEvent {
                            button: MouseButton::Left,
                            position: start,
                            click_count: 1,
                            ..Default::default()
                        }),
                        cx,
                    );
                })
                .unwrap();
                assert!(crate::markdown::selection::is_dragging());
                draw(window, cx);
                cx.update_window(window.into(), |_, window, cx| {
                    window.dispatch_event(
                        gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
                            position: end,
                            pressed_button: Some(MouseButton::Left),
                            ..Default::default()
                        }),
                        cx,
                    );
                })
                .unwrap();
                let selected =
                    crate::markdown::selection::selected_text().expect("active text must select");
                assert!(!selected.is_empty());
                transcript.update(cx, |this, cx| {
                    feed(
                        this,
                        entries(
                            MessageStatus::Streaming,
                            "Selectable response text. More output.",
                        ),
                        cx,
                    )
                });
                draw(window, cx);
                assert_eq!(
                    crate::markdown::selection::selected_text(),
                    Some(selected.clone())
                );
                cx.update_window(window.into(), |_, window, cx| {
                    window.dispatch_event(
                        gpui::PlatformInput::MouseUp(gpui::MouseUpEvent {
                            button: MouseButton::Left,
                            position: end,
                            ..Default::default()
                        }),
                        cx,
                    );
                })
                .unwrap();
                transcript.update(cx, |this, cx| {
                    feed(
                        this,
                        entries(
                            MessageStatus::Complete,
                            "Selectable response text. More output.",
                        ),
                        cx,
                    )
                });
                draw(window, cx);
                assert_eq!(crate::markdown::selection::selected_text(), Some(selected));
                crate::markdown::selection::clear_if_owner("reply#text.0:0");
            });
        }

        #[test]
        fn runway_first_echo_starts_a_glide_in_an_empty_chat() {
            with_window(|transcript, window, cx| {
                transcript.update(cx, |this, cx| {
                    feed(this, vec![], cx);
                    this.rail_enabled = false;
                });
                draw(window, cx);
                transcript.update(cx, |this, cx| {
                    this.on_own_send("chat".into(), "prompt".into(), cx)
                });
                draw(window, cx);
                transcript.update(cx, |this, cx| feed(this, vec![prompt("prompt")], cx));
                draw(window, cx);
                let mut previous = transcript.read(cx).list.bounds_for_item(0).unwrap().top();
                assert!(
                    previous > px(400.0),
                    "first echo skipped its glide: {previous:?}"
                );
                for _ in 0..80 {
                    tick(&transcript, window, cx);
                    let top = transcript.read(cx).list.bounds_for_item(0).unwrap().top();
                    assert!(top <= previous + px(0.5));
                    assert!(previous - top < px(150.0));
                    previous = top;
                }
                assert!(previous.abs() <= px(1.0));
            });
        }

        #[test]
        fn runway_real_stream_consumes_reservation_then_follows_until_completion() {
            with_window(|transcript, window, cx| {
                transcript.update(cx, |this, cx| {
                    feed(this, vec![prompt("prompt")], cx);
                    this.rail_enabled = false;
                });
                draw(window, cx);
                transcript.update(cx, |this, cx| {
                    this.on_own_send("chat".into(), "prompt".into(), cx)
                });
                draw(window, cx);
                for _ in 0..80 {
                    tick(&transcript, window, cx);
                }
                let mut text = String::new();
                let mut handed_off = false;
                for chunk in 0..30 {
                    text.push_str(&format!("\n\nSection {chunk}. A paragraph to explain the result.\n\n```text\ncontent {chunk}\n```\n"));
                    transcript.update(cx, |this, cx| {
                        feed(
                            this,
                            vec![
                                prompt("prompt"),
                                assistant(
                                    "reply",
                                    MessageStatus::Streaming,
                                    vec![text_part("text", &text)],
                                ),
                            ],
                            cx,
                        )
                    });
                    draw(window, cx);
                    let this = transcript.read(cx);
                    if this.own_turn.is_some() && !this.list.tail_reservation_filled() {
                        assert!(
                            this.list.max_offset_for_scrollbar().y <= px(2.5),
                            "provisional blank space after chunk {chunk}"
                        );
                    }
                    for _ in 0..50 {
                        tick(&transcript, window, cx);
                    }
                    let this = transcript.read(cx);
                    if this.own_turn.is_none() {
                        handed_off = true;
                        assert!(this.pinned, "overflow lost automatic following");
                        assert!(
                            this.distance_from_bottom() <= 1.0,
                            "stream stopped following at chunk {chunk}"
                        );
                    }
                }
                assert!(handed_off, "long output never retired the runway");
                transcript.update(cx, |this, cx| {
                    feed(
                        this,
                        vec![
                            prompt("prompt"),
                            assistant(
                                "reply",
                                MessageStatus::Complete,
                                vec![text_part("text", &text)],
                            ),
                        ],
                        cx,
                    )
                });
                draw(window, cx);
                for _ in 0..50 {
                    tick(&transcript, window, cx);
                }
                assert!(transcript.read(cx).distance_from_bottom() <= 1.0);
            });
        }

        #[test]
        fn runway_wheel_down_cannot_enter_a_temporary_gap_or_reverse() {
            with_window(|transcript, window, cx| {
                transcript.update(cx, |this, cx| {
                    this.rows = vec![viewport_row("prompt", "prompt")];
                    this.list.reset(1);
                    this.rail_enabled = false;
                    this.on_own_send("chat".into(), "prompt".into(), cx);
                    this.list.scroll_to(ListOffset::default());
                });
                draw(window, cx);
                transcript.update(cx, |this, cx| append_runway_rows(this, 3, cx));
                draw(window, cx);
                let mut previous = px(0.0);
                for _ in 0..20 {
                    wheel(window, -60.0, cx);
                    assert!(
                        !transcript.read(cx).own_turn.as_ref().unwrap().held,
                        "real wheel event must release the hold"
                    );
                    tick(&transcript, window, cx);
                    let this = transcript.read(cx);
                    let top = this
                        .list
                        .bounds_for_item(0)
                        .map(|bounds| bounds.top())
                        .unwrap_or_else(|| {
                            this.list.viewport_bounds().top()
                                + this.list.offset_for_item(0)
                                + this.list.scroll_px_offset_for_scrollbar().y
                        });
                    assert!(top >= px(-2.5), "wheel entered a blank runway: {top:?}");
                    assert!(
                        top <= previous + px(0.5),
                        "downward wheel reversed: {previous:?} -> {top:?}"
                    );
                    previous = top;
                }
            });
        }

        #[test]
        fn runway_background_burst_and_downward_input_reach_the_new_tail() {
            with_window(|transcript, window, cx| {
                transcript.update(cx, |this, cx| {
                    feed(this, vec![prompt("prompt")], cx);
                    this.rail_enabled = false;
                });
                draw(window, cx);
                transcript.update(cx, |this, cx| {
                    this.on_own_send("chat".into(), "prompt".into(), cx)
                });
                draw(window, cx);
                for _ in 0..80 {
                    tick(&transcript, window, cx);
                }

                let mut text = String::new();
                for chunk in 0..40 {
                    text.push_str(&format!(
                        "\n\nSection {chunk}\n\n```text\nresult {chunk}\n```\n"
                    ));
                    transcript.update(cx, |this, cx| {
                        feed(
                            this,
                            vec![
                                prompt("prompt"),
                                assistant(
                                    "reply",
                                    MessageStatus::Streaming,
                                    vec![text_part("text", &text)],
                                ),
                            ],
                            cx,
                        )
                    });
                }
                draw(window, cx);
                let mut previous = -transcript.read(cx).list.scroll_px_offset_for_scrollbar().y;
                for _ in 0..100 {
                    wheel(window, -180.0, cx);
                    tick(&transcript, window, cx);
                    let this = transcript.read(cx);
                    let current = -this.list.scroll_px_offset_for_scrollbar().y;
                    assert!(
                        current >= previous - px(1.0),
                        "refocus wheel snapped backward: {previous:?} -> {current:?}"
                    );
                    previous = current;
                }
                let this = transcript.read(cx);
                assert!(this.own_turn.is_none());
                assert!(
                    this.distance_from_bottom() <= 1.0,
                    "downward input never reached new output"
                );
                assert!(previous > px(800.0));
            });
        }

        #[test]
        fn runway_second_send_and_steer_keep_the_previous_viewport_until_echo() {
            with_window(|transcript, window, cx| {
                transcript.update(cx, |this, cx| {
                    feed(this, vec![prompt("first")], cx);
                    this.rail_enabled = false;
                });
                draw(window, cx);
                transcript.update(cx, |this, cx| {
                    this.on_own_send("chat".into(), "first".into(), cx)
                });
                draw(window, cx);
                for _ in 0..80 {
                    tick(&transcript, window, cx);
                }
                let mut entries = vec![prompt("first")];
                for (ix, status) in [MessageStatus::Complete, MessageStatus::Streaming]
                    .into_iter()
                    .enumerate()
                {
                    entries.push(assistant(
                        &format!("reply-{ix}"),
                        status,
                        vec![text_part("text", "A short answer.")],
                    ));
                    transcript.update(cx, |this, cx| feed(this, entries.clone(), cx));
                    draw(window, cx);
                    for _ in 0..10 {
                        tick(&transcript, window, cx);
                    }
                    let before = transcript.read(cx).list.scroll_px_offset_for_scrollbar().y;
                    let id = format!("next-{ix}");
                    transcript.update(cx, |this, cx| {
                        this.on_own_send("chat".into(), id.clone(), cx)
                    });
                    draw(window, cx);
                    assert!(
                        (transcript.read(cx).list.scroll_px_offset_for_scrollbar().y - before)
                            .abs()
                            <= px(1.0),
                        "waiting for echo moved the viewport"
                    );
                    entries.push(prompt(&id));
                    transcript.update(cx, |this, cx| feed(this, entries.clone(), cx));
                    draw(window, cx);
                    let anchor = transcript.read(cx).own_turn_anchor_ix().unwrap();
                    let mut previous = transcript
                        .read(cx)
                        .list
                        .bounds_for_item(anchor)
                        .unwrap()
                        .top();
                    assert!(previous > px(Transcript::own_send_inset(anchor) + 40.0));
                    for _ in 0..80 {
                        tick(&transcript, window, cx);
                        let top = transcript
                            .read(cx)
                            .list
                            .bounds_for_item(anchor)
                            .unwrap()
                            .top();
                        assert!(top <= previous + px(0.5), "repeat send reversed");
                        assert!(
                            top >= px(Transcript::own_send_inset(anchor) - 2.5),
                            "repeat send overshot"
                        );
                        assert!(previous - top < px(150.0), "repeat send jumped");
                        previous = top;
                    }
                }
            });
        }

        #[test]
        fn runway_user_scroll_up_stays_released_when_output_overflows() {
            with_window(|transcript, window, cx| {
                transcript.update(cx, |this, cx| {
                    let mut entries = vec![prompt("old")];
                    entries.push(assistant(
                        "history",
                        MessageStatus::Complete,
                        vec![text_part("text", &"History paragraph.\n\n".repeat(80))],
                    ));
                    entries.push(prompt("prompt"));
                    feed(this, entries, cx);
                    this.rail_enabled = false;
                });
                draw(window, cx);
                transcript.update(cx, |this, cx| {
                    this.on_own_send("chat".into(), "prompt".into(), cx)
                });
                draw(window, cx);
                for _ in 0..80 {
                    tick(&transcript, window, cx);
                }
                wheel(window, 300.0, cx);
                draw(window, cx);
                assert!(!transcript.read(cx).own_turn.as_ref().unwrap().held);
                let before = transcript.read(cx).list.logical_scroll_top();
                transcript.update(cx, |this, cx| {
                    let mut entries = this.state.read(cx).transcript.clone();
                    entries.push(assistant(
                        "reply",
                        MessageStatus::Streaming,
                        vec![text_part("text", &"Long streamed reply.\n\n".repeat(80))],
                    ));
                    feed(this, entries, cx);
                });
                draw(window, cx);
                for _ in 0..80 {
                    tick(&transcript, window, cx);
                }
                let this = transcript.read(cx);
                assert!(!this.pinned, "background growth stole the user's viewport");
                let after = this.list.logical_scroll_top();
                assert_eq!(before.item_ix, after.item_ix);
                assert!((before.offset_in_item - after.offset_in_item).abs() <= px(1.0));
            });
        }

        #[test]
        fn runway_resizes_in_the_same_layout_without_a_provisional_gap() {
            struct SizedTranscript {
                transcript: Entity<Transcript>,
                height: f32,
            }
            impl Render for SizedTranscript {
                fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                    div()
                        .w_full()
                        .h(px(self.height))
                        .child(self.transcript.clone())
                }
            }
            with_window(|transcript, _, cx| {
                transcript.update(cx, |this, cx| {
                    this.rows = vec![viewport_row("prompt", "prompt")];
                    this.list.reset(1);
                    this.rail_enabled = false;
                    this.on_own_send("chat".into(), "prompt".into(), cx);
                    this.list.scroll_to(ListOffset::default());
                });
                let window = cx
                    .open_window(gpui::WindowOptions::default(), |_, cx| {
                        cx.new(|_| SizedTranscript {
                            transcript: transcript.clone(),
                            height: 600.0,
                        })
                    })
                    .unwrap();
                for height in [600.0, 900.0, 450.0, 800.0] {
                    window
                        .update(cx, |root, window, cx| {
                            root.height = height;
                            cx.notify();
                            window.refresh();
                        })
                        .unwrap();
                    cx.update_window(window.into(), |_, window, cx| {
                        let _ = window.draw(cx);
                    })
                    .unwrap();
                    let this = transcript.read(cx);
                    assert_eq!(this.list.viewport_bounds().size.height, px(height));
                    assert!(
                        (this.list.max_offset_for_scrollbar().y - px(2.0)).abs() <= px(0.5),
                        "resize exposed blank space"
                    );
                    assert!(this.list.bounds_for_item(0).unwrap().top().abs() <= px(0.5));
                }
            });
        }

        #[test]
        fn runway_direct_jump_to_an_unmeasured_tail_does_not_reserve_unknown_rows() {
            with_window(|transcript, window, cx| {
                transcript.update(cx, |this, cx| {
                    this.rows = (0..100)
                        .map(|ix| viewport_row(&format!("row-{ix}"), &format!("entry-{ix}")))
                        .collect();
                    this.list.reset(100);
                    this.list.scroll_to(ListOffset {
                        item_ix: 99,
                        offset_in_item: px(0.0),
                    });
                    this.pinned = false;
                    this.rail_enabled = false;
                    cx.notify();
                });
                draw(window, cx);
                let natural = transcript.read(cx).list.offset_for_item(100)
                    - transcript.read(cx).list.offset_for_item(99);
                transcript.update(cx, |this, cx| {
                    this.list.reset(100);
                    this.on_own_send("chat".into(), "entry-0".into(), cx);
                    this.release_own_turn_hold();
                    this.list.scroll_to(ListOffset {
                        item_ix: 99,
                        offset_in_item: px(0.0),
                    });
                });
                draw(window, cx);
                let this = transcript.read(cx);
                assert_eq!(
                    this.list.offset_for_item(100) - this.list.offset_for_item(99),
                    natural,
                    "unknown prefix rows created a blank tail"
                );
                assert!(this.distance_from_bottom() <= 1.0);
            });
        }

        #[test]
        fn runway_wheel_down_at_the_end_keeps_following_when_streaming_overflows() {
            with_window(|transcript, window, cx| {
                transcript.update(cx, |this, cx| {
                    feed(this, vec![prompt("prompt")], cx);
                    this.rail_enabled = false;
                });
                draw(window, cx);
                transcript.update(cx, |this, cx| {
                    this.on_own_send("chat".into(), "prompt".into(), cx)
                });
                draw(window, cx);
                for _ in 0..80 {
                    tick(&transcript, window, cx);
                }
                wheel(window, -60.0, cx);

                cx.defer(move |cx| {
                    assert!(
                        transcript.read(cx).pinned,
                        "downward input at the runway end must retain follow intent"
                    );
                    let mut text = String::new();
                    for chunk in 0..20 {
                        text.push_str(&format!(
                            "\n\nSection {chunk}\n\n```text\ncontent {chunk}\n```\n"
                        ));
                        transcript.update(cx, |this, cx| {
                            feed(
                                this,
                                vec![
                                    prompt("prompt"),
                                    assistant(
                                        "reply",
                                        MessageStatus::Streaming,
                                        vec![text_part("text", &text)],
                                    ),
                                ],
                                cx,
                            )
                        });
                        draw(window, cx);
                        for _ in 0..40 {
                            tick(&transcript, window, cx);
                        }
                    }
                    let this = transcript.read(cx);
                    assert!(this.own_turn.is_none());
                    assert!(this.pinned);
                    assert!(
                        this.distance_from_bottom() <= 1.0,
                        "output stopped following after the runway filled"
                    );
                });
            });
        }

        #[test]
        fn runway_down_then_up_before_overflow_preserves_the_user_viewport() {
            with_window(|transcript, window, cx| {
                transcript.update(cx, |this, cx| {
                    feed(
                        this,
                        vec![
                            prompt("old"),
                            assistant(
                                "history",
                                MessageStatus::Complete,
                                vec![text_part("text", &"History.\n\n".repeat(80))],
                            ),
                            prompt("prompt"),
                        ],
                        cx,
                    );
                    this.rail_enabled = false;
                });
                draw(window, cx);
                transcript.update(cx, |this, cx| {
                    this.on_own_send("chat".into(), "prompt".into(), cx)
                });
                draw(window, cx);
                for _ in 0..80 {
                    tick(&transcript, window, cx);
                }
                wheel(window, -60.0, cx);
                cx.defer(move |cx| {
                    assert!(transcript.read(cx).pinned);
                    draw(window, cx);
                    wheel(window, 300.0, cx);
                    assert!(
                        !transcript.read(cx).pinned,
                        "upward input must cancel the spring synchronously"
                    );
                    cx.defer(move |cx| {
                        assert!(!transcript.read(cx).pinned);
                        let before = transcript.read(cx).list.logical_scroll_top();
                        transcript.update(cx, |this, cx| {
                            let mut entries = this.state.read(cx).transcript.clone();
                            entries.push(assistant(
                                "reply",
                                MessageStatus::Streaming,
                                vec![text_part("text", &"New output.\n\n".repeat(80))],
                            ));
                            feed(this, entries, cx);
                        });
                        draw(window, cx);
                        for _ in 0..80 {
                            tick(&transcript, window, cx);
                        }
                        let this = transcript.read(cx);
                        assert!(!this.pinned);
                        let after = this.list.logical_scroll_top();
                        assert_eq!(before.item_ix, after.item_ix);
                        assert!((before.offset_in_item - after.offset_in_item).abs() <= px(1.0));
                    });
                });
            });
        }

        #[test]
        fn runway_absorbs_tail_shrinkage_in_the_same_layout() {
            with_window(|transcript, window, cx| {
                transcript.update(cx, |this, cx| {
                    let mut row = viewport_row("prompt", "prompt");
                    row.kind = RowKind::ErrorChip {
                        message: "line\n".repeat(12).into(),
                    };
                    this.rows = vec![row];
                    this.list.reset(1);
                    this.pinned = false;
                    this.rail_enabled = false;
                    cx.notify();
                });
                draw(window, cx);
                transcript.update(cx, |this, cx| {
                    this.on_own_send("chat".into(), "prompt".into(), cx)
                });
                draw(window, cx);
                transcript.update(cx, |this, cx| {
                    this.list.scroll_to(ListOffset {
                        item_ix: 0,
                        offset_in_item: px(0.0),
                    });
                    this.step_own_turn(cx);
                });
                draw(window, cx);
                let before = transcript.read(cx).list.bounds_for_item(0).unwrap();
                transcript.update(cx, |this, cx| {
                    this.rows[0].kind = RowKind::ErrorChip {
                        message: "done".into(),
                    };
                    this.list.remeasure_items(0..1);
                    cx.notify();
                });

                draw(window, cx);
                let after = transcript.read(cx).list.bounds_for_item(0).unwrap();
                assert_eq!(
                    before.top(),
                    after.top(),
                    "completion must not move the prompt"
                );
                assert_eq!(
                    before.size.height, after.size.height,
                    "the runway absorbs the shrink"
                );
                transcript.update(cx, |this, cx| {
                    this.rows[0].kind = RowKind::ErrorChip {
                        message: "line\n".repeat(100).into(),
                    };
                    this.list.remeasure_items(0..1);
                    cx.notify();
                });
                draw(window, cx);
                let overflow_height = transcript
                    .read(cx)
                    .list
                    .bounds_for_item(0)
                    .unwrap()
                    .size
                    .height;
                transcript.update(cx, |this, cx| {
                    this.step_own_turn(cx);
                    assert!(
                        this.own_turn.is_none(),
                        "overflow must retire the reservation"
                    );
                    assert!(this.pinned, "a held turn hands off to tail-follow");
                });
                draw(window, cx);
                assert_eq!(
                    transcript
                        .read(cx)
                        .list
                        .bounds_for_item(0)
                        .unwrap()
                        .size
                        .height,
                    overflow_height,
                    "retiring the minimum must be height-neutral"
                );
            });
        }

        fn render_next_diagram(transcript: &Entity<Transcript>, cx: &mut gpui::App) -> bool {
            transcript.update(cx, |this, cx| {
                let Some(code) = this.diagrams.borrow_mut().next_job() else {
                    return false;
                };
                let palette = crate::markdown::mermaid::Palette::from_theme(Theme::of(cx));
                let result = crate::markdown::mermaid::render(&code, &palette).and_then(|svg| {
                    crate::image_media::decode_image("image/svg+xml", svg.into_bytes())
                });
                assert!(result.is_ok(), "fixture diagram must render");
                this.finish_diagram(code, crate::theme::style_generation(), result, cx);
                true
            })
        }

        const MERMAID_FENCE: &str =
            "```mermaid\nflowchart TD\n    A[Request] --> B[Plan]\n    B --> C[Done]\n```\n";

        #[test]
        fn mermaid_streaming_tail_keeps_source_until_the_reply_moves_past_it() {
            with_window(|transcript, window, cx| {
                let reply = |status, text: String| {
                    vec![
                        prompt("prompt"),
                        assistant("reply", status, vec![text_part("text", &text)]),
                    ]
                };
                let mut text = String::from("Intro.\n\n");

                for token in MERMAID_FENCE.split_inclusive([' ', '\n']) {
                    text.push_str(token);
                    transcript.update(cx, |this, cx| {
                        this.rail_enabled = false;
                        feed(this, reply(MessageStatus::Streaming, text.clone()), cx)
                    });
                    tick(&transcript, window, cx);
                    let this = transcript.read(cx);
                    assert!(
                        this.diagram_worker.is_none(),
                        "a streaming tail fence must not start a render"
                    );
                    assert!(this.diagrams.borrow_mut().next_job().is_none());
                }

                text.push_str(&format!(
                    "\nAfter the diagram. {}",
                    "More detail. ".repeat(300)
                ));
                transcript.update(cx, |this, cx| {
                    feed(this, reply(MessageStatus::Streaming, text.clone()), cx)
                });
                draw(window, cx);
                assert!(
                    transcript.read(cx).diagram_worker.is_some(),
                    "a fence followed by more reply renders"
                );

                transcript.update(cx, |this, cx| {
                    this.pinned = false;
                    let ix = this
                        .rows
                        .iter()
                        .position(|row| row.id.as_ref() == "reply#text.1")
                        .unwrap();
                    this.list.scroll_to(ListOffset {
                        item_ix: ix,
                        offset_in_item: px(0.0),
                    });
                    cx.notify();
                });
                draw(window, cx);
                let fence_height = |cx: &gpui::App| {
                    let this = transcript.read(cx);
                    let ix = this
                        .rows
                        .iter()
                        .position(|row| row.id.as_ref() == "reply#text.1")
                        .unwrap();
                    this.list.bounds_for_item(ix).unwrap().size.height
                };
                let source_height = fence_height(cx);
                assert!(render_next_diagram(&transcript, cx));
                assert!(
                    !render_next_diagram(&transcript, cx),
                    "one request per source"
                );
                draw(window, cx);
                assert_ne!(
                    fence_height(cx),
                    source_height,
                    "the diagram replaced its source"
                );
                let frame: SharedString = "reply#text.1-mermaid-1".into();
                transcript.update(cx, |this, cx| {
                    assert_eq!(this.diagrams.borrow().ready_count(), 1);
                    this.diagrams.borrow_mut().toggle_source(&frame);
                    this.diagram_layout_changed(&["reply#text.1".into()], cx);
                });
                draw(window, cx);
                assert_eq!(
                    fence_height(cx),
                    source_height,
                    "the toggle restores the source"
                );

                transcript.update(cx, |this, cx| {
                    feed(this, reply(MessageStatus::Complete, text.clone()), cx)
                });
                draw(window, cx);
                let this = transcript.read(cx);
                assert!(this.diagrams.borrow().source_visible(&frame));
                assert!(this.diagrams.borrow_mut().next_job().is_none());
            });
        }

        #[test]
        fn mermaid_diagram_swap_keeps_a_pinned_stream_at_the_bottom() {
            with_window(|transcript, window, cx| {
                let intro = "A paragraph that explains the result in detail. ".repeat(12);
                let reply = |status, tail: &str| {
                    let mut text = String::new();
                    for section in 0..8 {
                        text.push_str(&format!("Section {section}. {intro}\n\n"));
                    }
                    text.push_str(MERMAID_FENCE);
                    text.push_str(tail);
                    vec![
                        prompt("prompt"),
                        assistant("reply", status, vec![text_part("text", &text)]),
                    ]
                };
                transcript.update(cx, |this, cx| {
                    this.rail_enabled = false;
                    feed(
                        this,
                        reply(MessageStatus::Streaming, "\nAfter the diagram."),
                        cx,
                    )
                });
                for _ in 0..50 {
                    tick(&transcript, window, cx);
                }
                let this = transcript.read(cx);
                assert!(this.pinned);
                assert!(
                    this.list.max_offset_for_scrollbar().y > px(100.0),
                    "must overflow"
                );
                assert!(this.distance_from_bottom() <= 1.0);
                assert!(render_next_diagram(&transcript, cx));
                for _ in 0..50 {
                    tick(&transcript, window, cx);
                }
                let this = transcript.read(cx);
                assert!(this.pinned, "a diagram swap is not user input");
                assert!(this.distance_from_bottom() <= 1.0, "pin follows the swap");

                transcript.update(cx, |this, cx| {
                    feed(
                        this,
                        reply(
                            MessageStatus::Streaming,
                            &format!("\nAfter the diagram.\n\n{intro}\n\n{intro}"),
                        ),
                        cx,
                    )
                });
                for _ in 0..50 {
                    tick(&transcript, window, cx);
                }
                let this = transcript.read(cx);
                assert!(this.pinned);
                assert!(this.distance_from_bottom() <= 1.0);
                assert!(this.diagrams.borrow_mut().next_job().is_none());
            });
        }

        #[test]
        fn mermaid_completion_renders_the_tail_without_moving_the_runway_prompt() {
            with_window(|transcript, window, cx| {
                transcript.update(cx, |this, cx| {
                    feed(this, vec![prompt("prompt")], cx);
                    this.rail_enabled = false;
                });
                draw(window, cx);
                transcript.update(cx, |this, cx| {
                    this.on_own_send("chat".into(), "prompt".into(), cx)
                });
                draw(window, cx);
                for _ in 0..80 {
                    tick(&transcript, window, cx);
                }
                let reply = |status| {
                    vec![
                        prompt("prompt"),
                        assistant(
                            "reply",
                            status,
                            vec![text_part(
                                "text",
                                &format!("Here it is:\n\n{MERMAID_FENCE}"),
                            )],
                        ),
                    ]
                };
                transcript.update(cx, |this, cx| {
                    feed(this, reply(MessageStatus::Streaming), cx)
                });
                for _ in 0..50 {
                    tick(&transcript, window, cx);
                }
                assert!(transcript.read(cx).diagram_worker.is_none());
                transcript.update(cx, |this, cx| {
                    feed(this, reply(MessageStatus::Complete), cx)
                });
                for _ in 0..50 {
                    tick(&transcript, window, cx);
                }
                let prompt_top = |cx: &gpui::App| {
                    let this = transcript.read(cx);
                    assert!(this.own_turn.is_some(), "a short reply keeps its runway");
                    this.list.bounds_for_item(0).unwrap().top()
                };
                let before = prompt_top(cx);
                assert!(render_next_diagram(&transcript, cx));

                draw(window, cx);
                assert_eq!(prompt_top(cx), before, "the diagram swap moved the prompt");
                let this = transcript.read(cx);
                assert!(
                    this.list.max_offset_for_scrollbar().y <= px(2.5),
                    "the swap opened blank space below the runway"
                );
                for _ in 0..50 {
                    tick(&transcript, window, cx);
                }
                assert_eq!(prompt_top(cx), before);

                let media = transcript
                    .read(cx)
                    .diagrams
                    .borrow()
                    .ready_media()
                    .expect("rendered diagram");
                cx.update_window(window.into(), |_, window, cx| {
                    transcript.update(cx, |this, cx| {
                        this.open_diagram_preview(media.clone(), window, cx)
                    });
                })
                .unwrap();
                draw(window, cx);
                transcript.update(cx, |this, cx| {
                    assert!(this.attachment_preview.is_some());
                    assert!(this.diagram_zoom.is_some());
                    this.close_diagram_zoom(cx);
                    assert!(this.attachment_preview.is_none());
                    assert!(this.diagram_zoom.is_none());
                });
                draw(window, cx);
            });
        }

        #[test]
        fn send_glide_never_crosses_the_prompt_during_remeasurement() {
            with_window(|transcript, window, cx| {
                transcript.update(cx, |this, cx| {
                    this.rows = (0..12)
                        .map(|ix| viewport_row(&format!("row-{ix}"), &format!("entry-{ix}")))
                        .collect();
                    this.list.reset(this.rows.len());
                    this.rail_enabled = false;
                    cx.notify();
                });
                draw(window, cx);
                transcript.update(cx, |this, cx| {
                    this.on_own_send("chat".into(), "entry-11".into(), cx)
                });
                draw(window, cx);
                let start_top = transcript.read(cx).list.bounds_for_item(11).unwrap().top();
                assert!(
                    start_top > px(Transcript::own_send_inset(11) + 100.0),
                    "installing the runway must preserve the start of the glide"
                );
                let mut previous_top = start_top;
                for _ in 0..90 {
                    draw(window, cx);
                    transcript.update(cx, |this, cx| {
                        this.remeasure_last_row();
                        this.own_turn_last_tick = Some(Instant::now() - Duration::from_millis(17));
                        this.step_own_turn(cx);
                    });
                    draw(window, cx);
                    let this = transcript.read(cx);
                    let bounds = this.list.bounds_for_item(11).unwrap();
                    assert!(
                        bounds.top() <= previous_top + px(0.5),
                        "the glide must not reverse"
                    );
                    previous_top = bounds.top();
                    let target =
                        this.list.viewport_bounds().top() + px(Transcript::own_send_inset(11));
                    assert!(
                        bounds.top() >= target - px(0.5),
                        "send overshot: {:?} < {:?}",
                        bounds.top(),
                        target
                    );
                }
                let this = transcript.read(cx);
                let bounds = this.list.bounds_for_item(11).unwrap();
                assert!(
                    (f32::from(bounds.top() - this.list.viewport_bounds().top())
                        - Transcript::own_send_inset(11))
                    .abs()
                        <= 1.0
                );
            });
        }

        #[test]
        fn background_overflow_retires_hold_before_the_tail_is_measured() {
            with_window(|transcript, window, cx| {
                transcript.update(cx, |this, cx| {
                    this.rows = (0..100)
                        .map(|ix| viewport_row(&format!("row-{ix}"), &format!("entry-{ix}")))
                        .collect();
                    this.list.reset(this.rows.len());
                    this.list.scroll_to(ListOffset {
                        item_ix: 0,
                        offset_in_item: px(0.0),
                    });
                    this.pinned = false;
                    this.rail_enabled = false;
                    this.own_turn = Some(OwnTurnAnchor {
                        chat_id: "chat".into(),
                        message_id: "entry-0".into(),
                        held: true,
                        positioned: true,
                        seen_prompt: true,
                    });
                    cx.notify();
                });
                draw(window, cx);
                transcript.update(cx, |this, cx| {
                    assert!(
                        this.list.bounds_for_item(99).is_none(),
                        "tail must remain virtualized"
                    );
                    this.step_own_turn(cx);
                    assert!(
                        this.own_turn.is_none(),
                        "a filled hold cannot wait on off-screen bounds"
                    );
                    assert!(this.pinned);
                });
            });
        }

        #[test]
        fn wheel_down_releases_stale_hold_before_a_background_frame_can_run() {
            with_transcript(|this, cx| {
                this.rows = vec![
                    viewport_row("prompt", "prompt"),
                    viewport_row("reply", "reply"),
                ];
                this.list.reset(2);
                this.own_turn = Some(OwnTurnAnchor {
                    chat_id: "chat".into(),
                    message_id: "prompt".into(),
                    held: true,
                    positioned: true,
                    seen_prompt: true,
                });
                this.own_turn_scheduled = true;

                this.list.scroll_to(ListOffset {
                    item_ix: 1,
                    offset_in_item: px(20.0),
                });
                this.handle_scroll(
                    &ListScrollEvent {
                        visible_range: 1..2,
                        count: 2,
                        is_scrolled: true,
                        is_following_tail: false,
                    },
                    cx,
                );
                assert!(
                    !this.own_turn.as_ref().unwrap().held,
                    "input must cancel the queued hold synchronously"
                );
                let entity = cx.entity();
                cx.defer(move |cx| {
                    let this = entity.read(cx);
                    assert!(!this.own_turn.as_ref().unwrap().held);
                    assert_eq!(this.list.logical_scroll_top().item_ix, 1);
                    assert_eq!(this.list.logical_scroll_top().offset_in_item, px(20.0));
                });
            });
        }

        #[test]
        fn expanding_streaming_prompt_does_not_retire_its_runway() {
            with_window(|transcript, window, cx| {
                let mut user = prompt("prompt");
                user.parts = vec![text_part("text", &"A long prompt line.\n".repeat(80))];
                transcript.update(cx, |this, cx| {
                    feed(
                        this,
                        vec![
                            user.clone(),
                            assistant(
                                "reply",
                                MessageStatus::Streaming,
                                vec![text_part("text", "A short live reply.")],
                            ),
                        ],
                        cx,
                    );
                    this.rail_enabled = false;
                    this.on_own_send("chat".into(), "prompt".into(), cx);
                });
                for _ in 0..80 {
                    tick(&transcript, window, cx);
                }
                let before = transcript.read(cx).list.max_offset_for_scrollbar();
                let toggle = |this: &mut Transcript, cx: &mut Context<Transcript>| {
                    let full_h = this.user_heights["prompt"].get();
                    this.toggle_user_fold(
                        "prompt".into(),
                        0,
                        USER_LINE_HEIGHT * USER_COLLAPSED_LINES as f32,
                        full_h,
                        true,
                    );
                    this.user_folds.get_mut("prompt").unwrap().toggled_at =
                        Some(Instant::now() - Duration::from_secs(5));
                    cx.notify();
                };
                transcript.update(cx, toggle);
                draw(window, cx);
                tick(&transcript, window, cx);
                assert!(
                    transcript.read(cx).own_turn.is_some(),
                    "Show more must not consume the runway as assistant output"
                );
                transcript.update(cx, toggle);
                draw(window, cx);
                tick(&transcript, window, cx);
                assert!(transcript.read(cx).own_turn.is_some());
                assert!(
                    (transcript.read(cx).list.max_offset_for_scrollbar().y - before.y).abs()
                        <= px(1.0),
                    "Show less must restore the original reservation"
                );
                transcript.update(cx, toggle);
                draw(window, cx);
                transcript.update(cx, |this, cx| {
                    feed(
                        this,
                        vec![
                            user,
                            assistant(
                                "reply",
                                MessageStatus::Streaming,
                                vec![text_part("text", &"More assistant output.\n\n".repeat(80))],
                            ),
                        ],
                        cx,
                    )
                });
                transcript.update(cx, |this, cx| this.jump_to_bottom(cx));
                for _ in 0..80 {
                    tick(&transcript, window, cx);
                }
                assert!(
                    transcript.read(cx).own_turn.is_none(),
                    "real output must still retire the reservation while the prompt is expanded"
                );
            });
        }

        #[test]
        fn folding_releases_sent_turn_hold_without_removing_reservation() {
            with_transcript(|transcript, _| {
                for reduced_motion in [false, true] {
                    for open in [false, true] {
                        transcript.own_turn = Some(OwnTurnAnchor {
                            chat_id: "chat".into(),
                            message_id: "prompt".into(),
                            held: true,
                            positioned: true,
                            seen_prompt: true,
                        });
                        transcript.pinned = true;
                        transcript.spring_kick = true;
                        transcript.own_turn_last_tick = Some(Instant::now());
                        transcript
                            .user_folds
                            .entry("prompt".into())
                            .or_default()
                            .open = Some(open);

                        transcript.toggle_user_fold(
                            "prompt".into(),
                            0,
                            110.0,
                            2200.0,
                            reduced_motion,
                        );

                        let turn = transcript.own_turn.as_ref().unwrap();
                        assert!(
                            !turn.held,
                            "an outgrown reservation must not re-engage the pin"
                        );
                        assert!(transcript.own_turn_last_tick.is_none());
                        assert!(!transcript.pinned);
                        assert!(!transcript.spring_kick);
                        assert_eq!(transcript.user_folds["prompt"].open, Some(!open));
                    }
                }
            });
        }

        #[test]
        fn navigation_cancels_fold_compensation_before_queued_frame() {
            with_transcript(|transcript, cx| {
                for navigation in ["wheel", "rail", "bottom", "send"] {
                    transcript.user_collapse_scroll = Some(UserCollapseScroll {
                        started_at: Instant::now(),
                        duration_ms: 850,
                        height_delta: 2000.0,
                        row_ix: 0,
                        initial_top: -1000.0,
                        target_top: 80.0,
                    });
                    transcript.user_collapse_scroll_scheduled = true;
                    let hold_token = transcript.user_hold_token;
                    match navigation {
                        "wheel" => transcript.handle_scroll(
                            &ListScrollEvent {
                                visible_range: 0..0,
                                count: 0,
                                is_scrolled: true,
                                is_following_tail: false,
                            },
                            cx,
                        ),
                        "rail" => transcript.begin_scroll_navigation(),
                        "bottom" => transcript.jump_to_bottom(cx),
                        "send" => transcript.on_own_send("chat".into(), "prompt".into(), cx),
                        _ => unreachable!(),
                    }
                    assert!(transcript.user_collapse_scroll.is_none(), "{navigation}");
                    assert_ne!(
                        transcript.user_hold_token, hold_token,
                        "cancel stale long presses"
                    );
                    assert!(
                        transcript.user_collapse_scroll_scheduled,
                        "keep the queued-frame guard"
                    );

                    let offset = transcript.list.logical_scroll_top();
                    transcript.user_collapse_scroll_scheduled = false;
                    transcript.step_user_collapse_scroll(cx);
                    let after = transcript.list.logical_scroll_top();
                    assert_eq!(after.item_ix, offset.item_ix);
                    assert_eq!(after.offset_in_item, offset.offset_in_item);
                    assert!(transcript.user_collapse_scroll.is_none());
                }
            });
        }
    }

    #[test]
    fn long_prompts_collapse_and_short_ones_do_not() {
        assert!(!user_message_needs_collapse("short message"));
        assert!(!user_message_needs_collapse("1\n2\n3\n4\n5"));
        assert!(user_message_needs_collapse("1\n2\n3\n4\n5\n6"));
        assert!(
            !user_message_needs_collapse(&"x".repeat(240)),
            "ordinary two- or three-line prose must not grow a toggle"
        );
        assert!(!user_message_needs_collapse(
            &"x".repeat(USER_COLLAPSE_CHARS)
        ));
        assert!(user_message_needs_collapse(
            &"x".repeat(USER_COLLAPSE_CHARS + 1)
        ));
    }

    #[test]
    fn user_resize_duration_scales_with_distance_and_stays_bounded() {
        let short = user_resize_duration_ms(100.0);
        let medium = user_resize_duration_ms(600.0);
        let long = user_resize_duration_ms(2_000.0);
        assert!((220..=260).contains(&short));
        assert!(medium > short);
        assert_eq!(long, 850);
        assert_eq!(
            user_resize_spec(100.0).curve,
            motion::EASE_OUT,
            "short folds keep the decisive sidebar-like ease-out"
        );
        assert_eq!(
            user_resize_spec(2_000.0).curve,
            motion::EASE_IN_OUT,
            "large folds avoid front-loading the whole travel"
        );
    }

    #[test]
    fn expanding_a_prompt_is_not_a_row_change() {
        let mut entry = assistant("u3", MessageStatus::Complete, vec![]);
        entry.role = MessageRole::User;
        entry.status = None;
        entry.parts = vec![text_part("t0", &"a line\n".repeat(40))];
        let before = rows_for_entry(&entry, false, false, &mut parse);
        let after = rows_for_entry(&entry, false, false, &mut parse);
        assert_eq!(before.len(), 1);
        assert_eq!(before[0].id, after[0].id);
        assert_eq!(before[0].version, after[0].version);
    }

    #[test]
    fn user_rows_split_attachment_refs_from_text() {
        let content = crate::attachments::with_attachments(
            "what color is this?",
            &["/data/uploads/ab12-red.png".to_string()],
        );
        let mut entry = assistant("u2", MessageStatus::Complete, vec![]);
        entry.role = MessageRole::User;
        entry.status = None;
        entry.parts = vec![text_part("t0", &content)];
        let rows = rows_for_entry(&entry, false, false, &mut parse);
        assert_eq!(rows.len(), 1);
        let RowKind::User {
            text, attachments, ..
        } = &rows[0].kind
        else {
            panic!("expected a user row");
        };
        assert_eq!(text.as_ref(), "what color is this?");
        assert_eq!(rows[0].copy_text.as_deref(), Some("what color is this?"));
        assert_eq!(attachments.len(), 1);
        assert_eq!(attachments[0].path, "/data/uploads/ab12-red.png");
        assert_eq!(attachments[0].name, "ab12-red.png");

        let only = crate::attachments::with_attachments("", &["/a/p.png".to_string()]);
        entry.parts = vec![text_part("t0", &only)];
        let rows = rows_for_entry(&entry, false, false, &mut parse);
        let RowKind::User {
            text, attachments, ..
        } = &rows[0].kind
        else {
            panic!("expected a user row");
        };
        assert_eq!(text.as_ref(), "");
        assert!(rows[0].copy_text.is_none());
        assert_eq!(attachments.len(), 1);
    }

    #[test]
    fn bubble_chip_padding_is_shaped_in_geist() {
        let raw = format!(
            "open {} and {}",
            space_proto::attachment_mentions::attachment_mention_link(1, None),
            space_proto::attachment_mentions::attachment_mention_link(2, Some("notes.md")),
        );
        let (text, spans) = crate::composer::sent_mention_display(&raw).expect("chips project");
        let mut theme = Theme::dark();
        theme.font_sans = "Geist Mono".into();
        let runs = user_bubble_runs(&text, &spans, &theme);
        assert_eq!(runs.iter().map(|run| run.len).sum::<usize>(), text.len());
        let mut at = 0;
        let mut pads = Vec::new();
        for run in &runs {
            let range = at..at + run.len;
            at = range.end;
            if run.font.family.as_ref() == crate::composer::CHIP_PAD_FAMILY {
                pads.push(range);
            } else {
                assert_eq!(run.font.family.as_ref(), "Geist Mono");
            }
        }
        let expected: Vec<_> = spans
            .iter()
            .flat_map(|span| crate::composer::chip_pad_ranges(&span.range))
            .collect();
        assert_eq!(pads, expected);
    }

    #[gpui::test]
    fn sent_chips_show_upload_progress_until_their_bytes_land(cx: &mut gpui::TestAppContext) {
        use space_proto::attachment_mentions::attachment_mention_link;
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            gpui_base::init(cx);
            cx.set_global(Theme::dark());
            crate::settings::init(crate::settings::UiSettings::default(), dir.path(), cx);
        });
        let state = cx.new(|_| AppState::new());
        state.update(cx, |state, _| {
            state.apply_transfers(vec![space_proto::TransferProgress {
                upload_id: "att-1".into(),
                file_name: "Image 1.png".into(),
                done: 430,
                total: 1_000,
            }])
        });
        let transcript = cx.new(|cx| Transcript::new(state, cx));
        let body = format!(
            "compare {} with {} and {}",
            attachment_mention_link(1, None),
            attachment_mention_link(2, Some("notes.md")),
            attachment_mention_link(3, Some("done.md")),
        );
        let raw = crate::attachments::with_attachments(
            &body,
            &[
                "pending://att-1/Image 1.png".to_string(),
                "pending://att-2/notes.md".to_string(),
                "/uploads/ef56ab78-done.md".to_string(),
            ],
        );
        let mut entry = assistant("u5", MessageStatus::Complete, vec![]);
        entry.role = MessageRole::User;
        entry.status = None;
        entry.parts = vec![text_part("t0", &raw)];
        let rows = rows_for_entry(&entry, true, false, &mut parse);
        let RowKind::User {
            mentions,
            attachments,
            ..
        } = &rows[0].kind
        else {
            panic!("expected a user row");
        };
        assert!(attachments.is_empty());
        let mentions = mentions.clone();
        transcript.update(cx, |transcript, cx| {
            let overlays = transcript.chip_overlays(&"u5".into(), &mentions, &Theme::dark(), cx);

            assert_eq!(
                overlays
                    .iter()
                    .map(|overlay| (overlay.range.clone(), overlay.status.is_some()))
                    .collect::<Vec<_>>(),
                [
                    (mentions[0].range.clone(), true),
                    (mentions[1].range.clone(), true)
                ]
            );
            assert_eq!(
                transcript.upload_status("pending://att-1/Image 1.png", cx),
                (true, Some(43))
            );
            assert_eq!(
                transcript.upload_status("/uploads/ef56ab78-done.md", cx),
                (false, None)
            );
        });
    }

    #[test]
    fn user_bubbles_project_attachment_chips_in_place_of_the_strip() {
        use crate::composer::ChipKind;
        use space_proto::attachment_mentions::attachment_mention_link;
        let body = format!(
            "compare {} with {} and {}",
            attachment_mention_link(1, None),
            attachment_mention_link(2, Some("notes.md")),
            "[composer.rs](space-file:crates/ui/src/composer.rs)",
        );
        let raw = crate::attachments::with_attachments(
            &body,
            &[
                "/uploads/ab12cd34-Image_1.png".to_string(),
                "/uploads/ef56ab78-notes.md".to_string(),
                "/uploads/0a1b2c3d-Image_3.png".to_string(),
            ],
        );
        let mut entry = assistant("u4", MessageStatus::Complete, vec![]);
        entry.role = MessageRole::User;
        entry.status = None;
        entry.parts = vec![text_part("t0", &raw)];
        let rows = rows_for_entry(&entry, false, false, &mut parse);
        let RowKind::User {
            text,
            mentions,
            attachments,
            ..
        } = &rows[0].kind
        else {
            panic!("expected a user row");
        };
        assert!(!text.contains("space-") && !text.contains("Attached images"));
        assert_eq!(
            mentions.iter().map(|m| m.kind).collect::<Vec<_>>(),
            [ChipKind::Image, ChipKind::File, ChipKind::File]
        );
        let labels: Vec<String> = mentions
            .iter()
            .map(|m| {
                text[m.range.clone()]
                    .trim_matches(|c: char| !c.is_alphanumeric())
                    .replace('\u{a0}', " ")
            })
            .collect();
        assert_eq!(labels, ["Image 1", "notes.md", "composer.rs"]);

        assert_eq!(
            attachments
                .iter()
                .map(|a| a.path.as_str())
                .collect::<Vec<_>>(),
            ["/uploads/0a1b2c3d-Image_3.png"]
        );
        assert_eq!(
            mentions
                .iter()
                .map(|m| m.upload.as_deref())
                .collect::<Vec<_>>(),
            [
                Some("/uploads/ab12cd34-Image_1.png"),
                Some("/uploads/ef56ab78-notes.md"),
                None
            ]
        );

        let raw = crate::attachments::with_attachments("", &["/uploads/ef56ab78-notes.md".into()]);
        entry.parts = vec![text_part("t0", &raw)];
        let rows = rows_for_entry(&entry, false, false, &mut parse);
        let RowKind::User {
            text, attachments, ..
        } = &rows[0].kind
        else {
            panic!("expected a user row");
        };
        assert!(text.is_empty());
        assert_eq!(attachments.len(), 1);
    }

    #[test]
    fn user_rows_project_file_mentions_into_chips() {
        let raw = "look at [composer.rs](space-file:crates/ui/src/composer.rs) please";
        let mut entry = assistant("u3", MessageStatus::Complete, vec![]);
        entry.role = MessageRole::User;
        entry.status = None;
        entry.parts = vec![text_part("t0", raw)];
        let rows = rows_for_entry(&entry, false, false, &mut parse);
        let RowKind::User { text, mentions, .. } = &rows[0].kind else {
            panic!("expected a user row");
        };
        assert!(
            !text.contains("space-file:"),
            "raw link left visible: {text}"
        );
        assert!(text.contains("composer.rs"));
        assert_eq!(mentions.len(), 1);
        assert_eq!(mentions[0].kind, crate::composer::ChipKind::File);
        assert_eq!(mentions[0].path.as_ref(), "crates/ui/src/composer.rs");
        let chip = &text[mentions[0].range.clone()];
        assert!(chip.starts_with('\u{00A0}') && chip.contains("composer.rs"));
        assert_eq!(rows[0].version, (raw.len() as u64) << 1);

        entry.parts = vec![text_part("t0", "no mentions here")];
        let rows = rows_for_entry(&entry, false, false, &mut parse);
        let RowKind::User { text, mentions, .. } = &rows[0].kind else {
            panic!("expected a user row");
        };
        assert_eq!(text.as_ref(), "no mentions here");
        assert!(mentions.is_empty());
    }

    #[test]
    fn diff_rows_appends_and_middle_edits() {
        let entry1 = assistant("m1", MessageStatus::Complete, vec![text_part("t0", "one")]);
        let entry2 = assistant("m2", MessageStatus::Complete, vec![text_part("t0", "two")]);
        let r1 = rows_for_entry(&entry1, false, false, &mut parse);
        let mut both = r1.clone();
        both.extend(rows_for_entry(&entry2, false, false, &mut parse));

        assert!(diff_rows(&r1, &r1.clone()).is_none());

        assert_eq!(diff_rows(&r1, &both), Some((1..1, 1)));

        assert_eq!(diff_rows(&both, &r1), Some((1..2, 0)));

        let entry1b = assistant(
            "m1",
            MessageStatus::Complete,
            vec![text_part("t0", "one more")],
        );
        let mut both_b = rows_for_entry(&entry1b, false, false, &mut parse);
        both_b.extend(rows_for_entry(&entry2, false, false, &mut parse));
        assert_eq!(diff_rows(&both, &both_b), Some((0..1, 1)));

        let r2 = rows_for_entry(&entry2, false, false, &mut parse);
        assert_eq!(diff_rows(&r1, &r2), Some((0..1, 1)));
    }

    #[test]
    fn diff_handles_live_to_split_growth() {
        let live = assistant("m1", MessageStatus::Streaming, vec![text_part("t0", MD)]);
        let done = assistant("m1", MessageStatus::Complete, vec![text_part("t0", MD)]);
        let live_rows = rows_for_entry(&live, false, false, &mut parse);
        let done_rows = rows_for_entry(&done, false, false, &mut parse);

        assert_eq!(diff_rows(&live_rows, &done_rows), Some((0..3, 3)));
    }

    #[test]
    fn tool_diff_builds_real_hunks_with_context_and_numbers() {
        use crate::changes::LineKind;
        let old = (1..=20).map(|i| format!("line {i}")).collect::<Vec<_>>();
        let mut new = old.clone();
        new[9] = "LINE 10".into();
        let diff = space_proto::ToolDiff {
            path: "/w/a.rs".into(),
            old_text: Some(old.join("\n") + "\n"),
            new_text: new.join("\n") + "\n",
        };
        let Some(ToolDetail::Diff {
            file,
            old_text,
            new_text,
        }) = tool_detail(None, Some(&diff), None)
        else {
            panic!("expected diff detail");
        };

        assert_eq!(file.hunks.len(), 1);
        let hunk = &file.hunks[0];
        assert_eq!(hunk.header, "@@ -7,7 +7,7 @@");
        assert_eq!(hunk.lines.len(), 8);
        let del = hunk
            .lines
            .iter()
            .find(|l| l.kind == LineKind::Del)
            .expect("del line");
        assert_eq!(del.old_no, Some(10));
        assert_eq!(del.new_no, None);
        assert_eq!(del.text, "line 10");
        let add = hunk
            .lines
            .iter()
            .find(|l| l.kind == LineKind::Add)
            .expect("add line");
        assert_eq!(add.new_no, Some(10));
        assert_eq!(add.text, "LINE 10");
        assert_eq!((file.additions, file.deletions), (1, 1));
        assert_eq!(old_text.as_deref(), diff.old_text.as_deref());
        assert_eq!(new_text.as_deref(), Some(diff.new_text.as_str()));

        let created = space_proto::ToolDiff {
            path: "/w/new.txt".into(),
            old_text: None,
            new_text: "only\n".into(),
        };
        let Some(ToolDetail::Diff {
            file,
            old_text,
            new_text,
        }) = tool_detail(None, Some(&created), None)
        else {
            panic!("expected diff detail");
        };
        assert_eq!(file.status, crate::changes::FileStatus::Added);
        assert!(old_text.is_none());
        assert_eq!(new_text.as_deref(), Some("only\n"));

        let output = (0..40)
            .map(|i| format!("    indented {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let Some(ToolDetail::Output {
            lines,
            truncated_by,
        }) = tool_detail(Some(&output), None, None)
        else {
            panic!("expected output detail");
        };
        assert_eq!(lines.len(), OUTPUT_DETAIL_MAX_LINES);
        assert_eq!(truncated_by, 40 - OUTPUT_DETAIL_MAX_LINES);
        assert_eq!(lines[0].as_ref(), "    indented 0");

        let long = format!("{}\nshort", "é".repeat(1024 * 1024));
        let Some(ToolDetail::Output { lines, .. }) = tool_detail(Some(&long), None, None) else {
            panic!("expected output detail");
        };
        assert_eq!(lines[0].chars().count(), OUTPUT_LINE_MAX_CHARS + 1);
        assert!(lines[0].ends_with("é…"));
        assert_eq!(lines[1].as_ref(), "short");

        assert!(tool_detail(None, None, None).is_none());
        assert!(tool_detail(Some("\n\n"), None, None).is_none());
    }

    #[test]
    fn tool_group_summaries() {
        let exec = |c: &str| ToolItem {
            part_id: "fixture".into(),
            call: ToolCall::Exec { command: c.into() },
            is_error: false,
            resolved: true,
            detail: None,
            invocation: None,
            output_ref: None,
            output_bytes: None,
            diff_ref: None,
            subagent_ref: None,
            subagent_status: None,
            subagent_tail: None,
            kind: ToolItemKind::Call,
            images: Arc::new([]),
        };
        let edit = |p: &str| ToolItem {
            part_id: "fixture".into(),
            call: ToolCall::EditFile {
                path: p.into(),
                old_string: None,
                new_string: None,
            },
            is_error: false,
            resolved: true,
            detail: None,
            invocation: None,
            output_ref: None,
            output_bytes: None,
            diff_ref: None,
            subagent_ref: None,
            subagent_status: None,
            subagent_tail: None,
            kind: ToolItemKind::Call,
            images: Arc::new([]),
        };
        let tools = vec![
            exec("ls"),
            exec("pwd"),
            exec("make"),
            edit("a.rs"),
            edit("b.rs"),
        ];
        assert_eq!(
            tool_group_summary(&tools),
            "Ran 3 commands · edited 2 files"
        );

        let tools = vec![edit("a.rs"), edit("a.rs")];
        assert_eq!(tool_group_summary(&tools), "Edited 1 file");

        let mut failing = exec("boom");
        failing.is_error = true;
        assert_eq!(tool_group_summary(&[failing]), "Ran 1 command · 1 failed");

        let tools = vec![
            ToolItem {
                part_id: "fixture".into(),
                call: ToolCall::ReadFile { path: "x".into() },
                is_error: false,
                resolved: true,
                detail: None,
                invocation: None,
                output_ref: None,
                output_bytes: None,
                diff_ref: None,
                subagent_ref: None,
                subagent_status: None,
                subagent_tail: None,
                kind: ToolItemKind::Call,
                images: Arc::new([]),
            },
            ToolItem {
                part_id: "fixture".into(),
                call: ToolCall::Glob {
                    pattern: "*.rs".into(),
                },
                is_error: false,
                resolved: true,
                detail: None,
                invocation: None,
                output_ref: None,
                output_bytes: None,
                diff_ref: None,
                subagent_ref: None,
                subagent_status: None,
                subagent_tail: None,
                kind: ToolItemKind::Call,
                images: Arc::new([]),
            },
            ToolItem {
                part_id: "fixture".into(),
                call: ToolCall::WebSearch { query: "q".into() },
                is_error: false,
                resolved: true,
                detail: None,
                invocation: None,
                output_ref: None,
                output_bytes: None,
                diff_ref: None,
                subagent_ref: None,
                subagent_status: None,
                subagent_tail: None,
                kind: ToolItemKind::Call,
                images: Arc::new([]),
            },
        ];
        assert_eq!(tool_group_summary(&tools), "Read 1 file · searched 2 times");
    }

    #[test]
    fn subagent_tab_titles() {
        let named = ToolCall::Unknown {
            name: "Agent: scan repo".into(),
            input: None,
        };
        assert_eq!(subagent_tab_title(&named).as_ref(), "scan repo");

        let bare = ToolCall::Unknown {
            name: "Task".into(),
            input: Some(serde_json::json!({
                "description": "Agent: audit the auth flow",
                "prompt": "very long instructions…",
            })),
        };
        assert_eq!(subagent_tab_title(&bare).as_ref(), "audit the auth flow");

        let compound = ToolCall::Unknown {
            name: "Taskmaster".into(),
            input: None,
        };
        assert_eq!(subagent_tab_title(&compound).as_ref(), "Taskmaster");

        let blank = ToolCall::Unknown {
            name: "agent".into(),
            input: None,
        };
        assert_eq!(subagent_tab_title(&blank).as_ref(), "Subagent");

        let long = ToolCall::Unknown {
            name: "x".repeat(120),
            input: None,
        };
        let title = subagent_tab_title(&long);
        assert_eq!(title.chars().count(), SUBAGENT_TITLE_MAX + 1);
        assert!(title.ends_with('…'));

        assert_eq!(
            subagent_tab_title(&ToolCall::Exec {
                command: "ls".into()
            })
            .as_ref(),
            "Subagent"
        );
    }

    #[test]
    fn tool_chip_labels_per_kind() {
        assert_eq!(
            tool_chip_content(&ToolCall::Exec {
                command: "cargo test".into()
            }),
            ("Run", "cargo test".to_string())
        );
        assert_eq!(
            tool_chip_content(&ToolCall::Search {
                pattern: "foo".into(),
                path: Some("src".into())
            }),
            ("Search", "foo in src".to_string())
        );
        assert_eq!(
            tool_chip_content(&ToolCall::ApplyPatch { path: None }),
            ("Patch", "workspace".to_string())
        );
        assert_eq!(
            tool_chip_content(&ToolCall::Mcp {
                server: "gh".into(),
                tool: "issues".into(),
                input: None
            }),
            ("MCP", "gh · issues".to_string())
        );
        let todo = ToolCall::Todo {
            items: vec![
                space_proto::TodoItem::new("a", space_proto::TodoStatus::Completed),
                space_proto::TodoItem::new("b", space_proto::TodoStatus::Pending),
            ],
        };
        assert_eq!(tool_chip_content(&todo), ("Todo", "1/2 done".to_string()));
    }

    #[test]
    fn file_action_badges_show_only_the_file_name() {
        assert_eq!(file_badge_name("/Users/me/project/src/main.rs"), "main.rs");
        assert_eq!(
            file_badge_name("crates/ui/src/transcript.rs"),
            "transcript.rs"
        );
        assert_eq!(file_badge_name(r"C:\project\src\main.rs"), "main.rs");
        assert_eq!(file_badge_name("src/components/"), "components");
        assert_eq!(file_badge_name("main.rs"), "main.rs");
        assert_eq!(file_badge_name(""), "");
    }

    #[gpui::test]
    fn tool_file_badge_opens_linkable_files_without_toggling_the_chip(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::Modifiers;

        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            gpui_base::init(cx);
            cx.set_global(Theme::dark());
            crate::settings::init(crate::settings::UiSettings::default(), dir.path(), cx);
        });
        let opened: Rc<RefCell<Vec<render::LinkActivation>>> = Rc::default();
        let recorded = opened.clone();
        let opener = ToolFileOpener {
            link: render::LinkUi {
                source_session: Some("chat".into()),
                source_local: true,
                file_roots: Some(Rc::new(vec![crate::workspace_links::FileLinkRoot {
                    chat: Some("chat".into()),
                    root: "/work/app".into(),
                    local: true,
                }])),
                handler: Rc::new(move |activation, _, _| {
                    recorded.borrow_mut().push(activation.clone());
                    render::LinkOutcome::Internal
                }),
            },
        };
        assert!(opener.opens("/work/app/src/guard.rs"));
        assert!(opener.opens("src/guard.rs"));

        assert!(opener.opens("/tmp/report.md"));
        assert!(!opener.opens("/work/app/../secret.rs"));
        assert!(!opener.opens("../secret.rs"));

        let read = |path: &str| ToolItem {
            part_id: "fixture".into(),
            images: Default::default(),
            call: ToolCall::ReadFile { path: path.into() },
            is_error: false,
            resolved: true,
            detail: None,
            invocation: None,
            output_ref: None,
            output_bytes: None,
            diff_ref: None,
            subagent_ref: None,
            subagent_status: None,
            subagent_tail: None,
            kind: ToolItemKind::Call,
        };

        struct ChipFixture {
            tool: ToolItem,
            opener: ToolFileOpener,
            toggles: Rc<Cell<usize>>,
        }
        impl Render for ChipFixture {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let theme = Theme::of(cx).clone();
                let toggles = self.toggles.clone();
                div().w(px(600.0)).child(
                    div()
                        .id("chip-toggle")
                        .debug_selector(|| "chip-toggle".into())
                        .on_click(move |_, _, _| toggles.set(toggles.get() + 1))
                        .child(chip_header(
                            &self.tool,
                            false,
                            Some(&self.opener),
                            &theme,
                            cx.entity_id(),
                            cx,
                        )),
                )
            }
        }

        let toggles = Rc::new(Cell::new(0));
        let (_inside, window) = cx.add_window_view(|_, _| ChipFixture {
            tool: read("/work/app/src/guard.rs"),
            opener: opener.clone(),
            toggles: toggles.clone(),
        });
        window.update(|window, cx| window.draw(cx).clear());
        let badge = window
            .debug_bounds("tool-file-badge")
            .expect("a workspace file badge is clickable");
        window.simulate_click(badge.center(), Modifiers::default());
        {
            let opened = opened.borrow();
            assert_eq!(opened.len(), 1);
            assert_eq!(opened[0].target.original, "/work/app/src/guard.rs");
            assert_eq!(opened[0].action, render::LinkAction::Primary);
            assert_eq!(opened[0].source_session.as_deref(), Some("chat"));
        }
        assert_eq!(
            toggles.get(),
            0,
            "opening the file must not toggle the chip"
        );

        let row = window.debug_bounds("chip-toggle").unwrap();
        window.simulate_click(
            gpui::point(row.left() + px(2.0), row.center().y),
            Modifiers::default(),
        );
        assert_eq!(toggles.get(), 1);
        assert_eq!(opened.borrow().len(), 1);

        let unlinkable_toggles = Rc::new(Cell::new(0));
        let (_unlinkable, window) = cx.add_window_view(|_, _| ChipFixture {
            tool: read("../secret.rs"),
            opener: opener.clone(),
            toggles: unlinkable_toggles.clone(),
        });
        window.update(|window, cx| window.draw(cx).clear());
        assert!(
            window.debug_bounds("tool-file-badge").is_none(),
            "paths the link handler cannot open keep an inert badge"
        );
    }

    #[test]
    fn multiline_command_flattens_to_one_chip_line() {
        let (label, detail) = tool_chip_content(&ToolCall::Exec {
            command: "set -e\nfixture_in_original=0\n\tgrep -c  \"x\"".into(),
        });
        assert_eq!(label, "Run");
        assert_eq!(detail, "set -e fixture_in_original=0 grep -c \"x\"");
        assert!(!detail.contains('\n'));

        assert_eq!(chips_height(1), CHIPS_TOP_PAD + CHIP_HEIGHT);

        let (_, q) = tool_chip_content(&ToolCall::WebSearch {
            query: "line one\nline two".into(),
        });
        assert_eq!(q, "line one line two");
    }

    #[test]
    fn call_block_carries_the_full_invocation() {
        let Some(ToolDetail::Output {
            lines,
            truncated_by,
        }) = call_block(&ToolCall::Exec {
            command: "set -e\ncargo test".into(),
        })
        else {
            panic!("expected an output block")
        };
        assert_eq!(truncated_by, 0);
        assert_eq!(
            lines.iter().map(|l| l.as_ref()).collect::<Vec<_>>(),
            vec!["set -e", "cargo test"]
        );

        let Some(ToolDetail::Output { lines, .. }) = call_block(&ToolCall::Exec {
            command: "x".repeat(CALL_WRAP_COLS * 2 + 10),
        }) else {
            panic!("expected an output block")
        };
        assert_eq!(lines.len(), 3);
        assert!(lines.iter().all(|l| l.chars().count() <= CALL_WRAP_COLS));

        let Some(ToolDetail::Output { lines, .. }) = call_block(&ToolCall::Mcp {
            server: "gh".into(),
            tool: "issues".into(),
            input: Some(serde_json::json!({"repo": "space"})),
        }) else {
            panic!("expected an output block")
        };
        assert_eq!(lines[0].as_ref(), "gh · issues");
        assert!(lines.iter().any(|l| l.contains("\"repo\": \"space\"")));

        let Some(ToolDetail::Output { lines, .. }) = call_block(&ToolCall::Todo {
            items: vec![
                space_proto::TodoItem::new("a", space_proto::TodoStatus::Completed),
                space_proto::TodoItem::new("b", space_proto::TodoStatus::InProgress),
                space_proto::TodoItem::new("c", space_proto::TodoStatus::Pending),
            ],
        }) else {
            panic!("expected an output block")
        };
        assert_eq!(
            lines.iter().map(|l| l.as_ref()).collect::<Vec<_>>(),
            vec!["[x] a", "[~] b", "[ ] c"]
        );

        assert!(
            call_block(&ToolCall::Exec {
                command: "  \n ".into()
            })
            .is_none()
        );
    }

    #[test]
    fn timestamp_strip_lands_on_the_last_settled_row() {
        use chrono::FixedOffset;

        let tz = FixedOffset::west_opt(4 * 3600).unwrap();
        let ms = chrono::DateTime::parse_from_rfc3339("2026-07-01T19:45:00Z")
            .unwrap()
            .timestamp_millis();
        assert_eq!(format_timestamp(ms, &tz), "Jul 1, 3:45 PM");

        let user = SessionMessageEntry {
            id: "u1".into(),
            role: MessageRole::User,
            parts: vec![text_part("p1", "hi")],
            created_at: ms,
            device_id: "dev".into(),
            status: None,
            continuation_of: None,
            duration_ms: None,
        };
        let rows = rows_for_entry(&user, true, false, &mut parse);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].timestamp, Some(ms));

        let done = assistant(
            "a1",
            MessageStatus::Complete,
            vec![text_part("p1", "one\n\ntwo")],
        );
        let rows = rows_for_entry(&done, false, false, &mut parse);
        assert!(rows.len() >= 2);
        assert_eq!(rows.last().unwrap().timestamp, Some(done.created_at));
        assert_eq!(
            rows.last().unwrap().copy_text.as_deref(),
            Some("one\n\ntwo")
        );
        assert!(rows[..rows.len() - 1].iter().all(|r| r.timestamp.is_none()));
        assert!(rows[..rows.len() - 1].iter().all(|r| r.copy_text.is_none()));

        let live = assistant(
            "a2",
            MessageStatus::Streaming,
            vec![text_part("p1", "streaming…")],
        );
        let rows = rows_for_entry(&live, false, false, &mut parse);
        assert!(rows.iter().all(|r| r.timestamp.is_none()));
        assert!(rows.iter().all(|r| r.copy_text.is_none()));

        assert!(rows.iter().all(|r| r.entry_id.as_ref() == live.id));
    }

    #[test]
    fn message_copy_keeps_authored_text_and_excludes_tool_traces() {
        let entry = assistant(
            "a-copy",
            MessageStatus::Complete,
            vec![
                text_part("p1", "First **paragraph**."),
                tool_part("tool", "printf hidden"),
                text_part("p2", "    indented code\n    stays indented"),
            ],
        );
        assert_eq!(
            assistant_copy_text(&entry).as_deref(),
            Some("First **paragraph**.\n\n    indented code\n    stays indented")
        );
    }

    #[test]
    fn single_line_collapses_all_whitespace_runs() {
        assert_eq!(single_line("a\nb"), "a b");
        assert_eq!(single_line("  a\t\t b \r\n c  "), "a b c");
        assert_eq!(single_line("plain"), "plain");
        assert_eq!(single_line(""), "");
        assert_eq!(single_line("\n\n"), "");
    }

    #[test]
    fn chips_height_is_analytic() {
        assert_eq!(chips_height(0), 0.0);
        assert_eq!(chips_height(1), CHIPS_TOP_PAD + CHIP_HEIGHT);
        assert_eq!(
            chips_height(3),
            CHIPS_TOP_PAD + 3.0 * CHIP_HEIGHT + 2.0 * CHIP_GAP
        );
    }

    #[test]
    fn tool_row_reveal_honors_delay_easing_and_reduced_motion() {
        let epoch = Instant::now();
        let start = epoch + Duration::from_millis(TOOL_ROW_STAGGER_MS);
        assert_eq!(tool_row_reveal_progress(Some(start), epoch, false), 0.0);
        let halfway = tool_row_reveal_progress(
            Some(start),
            start + Duration::from_millis(TOOL_ROW_REVEAL.duration_ms / 2),
            false,
        );
        assert!(halfway > 0.5 && halfway < 1.0);
        assert_eq!(
            tool_row_reveal_progress(Some(start), start + TOOL_ROW_REVEAL.total(), false,),
            1.0
        );
        assert_eq!(tool_row_reveal_progress(Some(start), epoch, true), 1.0);
        assert_eq!(tool_row_reveal_progress(None, epoch, false), 1.0);
    }

    #[test]
    fn tool_connector_draws_continuously_before_revealing_the_branch() {
        let epoch = Instant::now();
        let start = epoch + Duration::from_millis(TOOL_ROW_STAGGER_MS);
        assert_eq!(
            tool_connector_reveal_progress(Some(start), epoch, false),
            0.0
        );
        assert_eq!(
            tool_connector_reveal_progress(Some(start), epoch, true),
            1.0
        );
        assert_eq!(tool_connector_reveal_progress(None, epoch, false), 1.0);
        let halfway = tool_connector_reveal_progress(
            Some(start),
            start + Duration::from_millis(TOOL_CONNECTOR_REVEAL.duration_ms / 2),
            false,
        );
        assert!(halfway > 0.9 && halfway < 1.0);

        assert_eq!(tool_connector_parts(0.0, false), (0.0, 0.0));
        assert_eq!(tool_connector_parts(0.44, true), (0.0, 0.0));
        assert_eq!(tool_connector_continuation(Some(0.0)), 0.0);
        assert!(tool_connector_continuation(Some(0.3)) > 0.0);
        assert_eq!(tool_connector_continuation(Some(0.45)), 1.0);

        let (incoming, branch) = tool_connector_parts(0.60, true);
        assert!(incoming > 0.0 && incoming < 1.0);
        assert_eq!(branch, 0.0);
        assert_eq!(tool_connector_parts(1.0, true), (1.0, 1.0));
        assert_eq!(tool_connector_continuation(None), 0.0);
    }

    #[test]
    fn tool_branch_reveal_tracks_distance_through_the_bend() {
        let length = |points: &[Point<f32>]| -> f32 {
            points
                .windows(2)
                .map(|p| (p[1].x - p[0].x).hypot(p[1].y - p[0].y))
                .sum()
        };
        let full = activity_branch_points(1.0);
        assert_eq!(activity_branch_points(0.0), vec![point(0.0, 0.0)]);
        let end = full.last().unwrap();
        assert!((end.x - (ACTIVITY_BRANCH_END_X - ACTIVITY_TRUNK_X)).abs() < 0.0001);
        assert!((end.y - ACTIVITY_BEND_RADIUS).abs() < 0.0001);
        for progress in [0.1, 0.25, 0.5, 0.75, 0.9] {
            let partial = activity_branch_points(progress);
            assert!((length(&partial) / length(&full) - progress).abs() < 0.0001);
            assert!(
                partial
                    .windows(2)
                    .all(|p| p[1].x >= p[0].x && p[1].y >= p[0].y)
            );
        }
    }

    #[test]
    fn tool_title_shimmer_crosses_the_title_without_a_loop_seam() {
        assert_eq!(tool_title_shimmer_amount(0.5, 0.5), 1.0);
        assert_eq!(tool_title_shimmer_amount(0.0, 0.5), 0.0);
        assert_eq!(tool_title_shimmer_amount(1.0, 0.5), 0.0);
        assert!(tool_title_shimmer_amount(0.3, 0.5) > 0.4);
        assert!(tool_title_shimmer_amount(0.7, 0.5) > 0.4);
        for x in [0.0, 0.25, 0.5, 0.75, 1.0] {
            assert_eq!(
                tool_title_shimmer_amount(x, 0.0),
                tool_title_shimmer_amount(x, 1.0),
                "the repeating background must meet itself at x={x}"
            );
        }

        let start = Instant::now();
        assert_eq!(tool_title_shimmer_phase(start, start), 0.0);
        let halfway = start + TOOL_GROUP_SHIMMER_DURATION / 2;
        assert!((tool_title_shimmer_phase(start, halfway) - 0.5).abs() < f32::EPSILON);
        assert_eq!(
            tool_title_shimmer_phase(start, start + TOOL_GROUP_SHIMMER_DURATION),
            0.0
        );
    }

    #[test]
    fn flavour_words_rotate_every_seven_seconds() {
        let seed = flavour_seed("chat-1");
        assert_eq!(flavour_word(seed, 0), flavour_word(seed, 6));
        assert_ne!(flavour_word(seed, 0), flavour_word(seed, 7));

        assert_eq!(flavour_word(seed, 3), flavour_word(seed, 3));
    }

    #[test]
    fn elapsed_format_scales_from_seconds_to_days() {
        for (secs, expected) in [
            (-5, "0s"),
            (0, "0s"),
            (59, "59s"),
            (60, "1m 0s"),
            (92, "1m 32s"),
            (310, "5m 10s"),
            (3_599, "59m 59s"),
            (3_600, "1h 0m"),
            (4_800, "1h 20m"),
            (6_000, "1h 40m"),
            (86_399, "23h 59m"),
            (86_400, "1d 0h"),
            (183_845, "2d 3h"),
        ] {
            assert_eq!(format_elapsed(secs), expected, "elapsed seconds: {secs}");
        }
    }

    #[test]
    fn sending_bridge_holds_until_the_turn_outdates_the_send() {
        let send = chrono::DateTime::parse_from_rfc3339("2026-08-13T10:00:00Z")
            .unwrap()
            .to_utc();
        let before = send - chrono::Duration::seconds(90);
        let after = send + chrono::Duration::seconds(2);

        assert!(sending_bridge(Some(send), Some(before)));
        assert!(sending_bridge(Some(send), None));

        assert!(!sending_bridge(Some(send), Some(after)));

        assert!(!sending_bridge(None, Some(before)));
        assert!(!sending_bridge(None, None));
    }

    #[test]
    fn empty_text_parts_produce_no_rows() {
        let entry = assistant(
            "m9",
            MessageStatus::Streaming,
            vec![text_part("t0", ""), text_part("t1", "   ")],
        );
        assert!(rows_for_entry(&entry, false, false, &mut parse).is_empty());
    }

    type SilentEngine = (
        tokio::sync::mpsc::Receiver<String>,
        tokio::sync::mpsc::Sender<String>,
    );

    fn test_runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    fn remote_chats_state(
        cx: &mut gpui::TestAppContext,
        dir: &std::path::Path,
    ) -> (Entity<AppState>, SilentEngine) {
        cx.update(|cx| {
            gpui_base::init(cx);
            cx.set_global(Theme::dark());
            crate::settings::init(crate::settings::UiSettings::default(), dir, cx);
            crate::motion::set_reduced_motion(cx, true);
        });
        let (out, requests) = tokio::sync::mpsc::channel::<String>(256);
        let (replies, inbound) = tokio::sync::mpsc::channel::<String>(256);
        let engine =
            crate::state::EngineHandle::from_test_client(space_rpc::RpcClient::new(out, inbound));
        let state = cx.new(|_| {
            let mut state = AppState::new();
            state.local_device_id = Some("local".into());
            state.chats = ["a", "b"]
                .into_iter()
                .map(|id| {
                    serde_json::from_value(serde_json::json!({
                        "id": id, "deviceId": "omarchy", "archived": false,
                        "createdAt": chrono::Utc::now(),
                    }))
                    .unwrap()
                })
                .collect();
            state.set_test_engine(engine);
            state
        });
        (state, (requests, replies))
    }

    fn user_message(id: &str) -> SessionMessageEntry {
        SessionMessageEntry {
            id: id.into(),
            role: MessageRole::User,
            parts: Vec::new(),
            created_at: 0,
            device_id: "omarchy".into(),
            status: None,
            continuation_of: None,
            duration_ms: None,
        }
    }

    fn advance(cx: &mut gpui::TestAppContext, by: Duration) {
        cx.executor().advance_clock(by);
        cx.run_until_parked();
    }

    #[gpui::test]
    fn transcript_loader_waits_its_delay_under_reduced_motion(cx: &mut gpui::TestAppContext) {
        let runtime = test_runtime();
        let _guard = runtime.enter();
        let dir = tempfile::tempdir().unwrap();
        let (state, _engine) = remote_chats_state(cx, dir.path());
        let transcript = cx.new(|cx| Transcript::new(state.clone(), cx));
        state.update(cx, |state, cx| state.select_chat(Some("a".into()), cx));
        cx.run_until_parked();
        let loader = |cx: &mut gpui::TestAppContext| {
            transcript.read_with(cx, |this, _| {
                this.loader_shown.then_some(this.loading).flatten()
            })
        };
        assert_eq!(loader(cx), None);
        advance(cx, LOADER_DELAY - Duration::from_millis(1));
        assert_eq!(loader(cx), None, "too quick to flash a loader");
        advance(cx, Duration::from_millis(1));
        assert_eq!(loader(cx), Some(crate::state::TranscriptLoading::Opening));

        state.update(cx, |state, cx| {
            state.transcript_replayed = true;
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(loader(cx), Some(crate::state::TranscriptLoading::Syncing));

        state.update(cx, |state, cx| {
            state.transcript = vec![user_message("m1")];
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(loader(cx), None);
        assert!(transcript.read_with(cx, |this, _| this.loader_delay.is_none()));
    }

    #[gpui::test]
    fn transcript_loader_renders_centered_in_its_pane(cx: &mut gpui::TestAppContext) {
        let runtime = test_runtime();
        let _guard = runtime.enter();
        let dir = tempfile::tempdir().unwrap();
        let (state, _engine) = remote_chats_state(cx, dir.path());
        let transcript = cx.new(|cx| Transcript::new(state.clone(), cx));
        state.update(cx, |state, cx| state.select_chat(Some("a".into()), cx));
        cx.run_until_parked();
        advance(cx, LOADER_DELAY);
        assert!(transcript.read_with(cx, |this, _| this.loader_shown));
        struct Pane(Entity<Transcript>);
        impl Render for Pane {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .debug_selector(|| "transcript-pane".into())
                    .w(px(800.0))
                    .h(px(600.0))
                    .child(self.0.clone())
            }
        }
        let (_pane, window) = cx.add_window_view(|_, _| Pane(transcript.clone()));
        window.update(|window, cx| window.draw(cx).clear());
        let pane = window.debug_bounds("transcript-pane").unwrap();
        let loader = window
            .debug_bounds("transcript-loader")
            .expect("the loader renders");
        assert!(
            loader.top() >= pane.top()
                && loader.bottom() <= pane.bottom()
                && loader.left() >= pane.left()
                && loader.right() <= pane.right(),
            "the loader lies inside its pane: {loader:?} in {pane:?}"
        );
        assert!(
            f32::from(loader.center().y - pane.center().y).abs() < 1.0,
            "the loader is centered: {loader:?} in {pane:?}"
        );
    }

    #[gpui::test]
    fn cached_revisit_never_shows_the_loader(cx: &mut gpui::TestAppContext) {
        let runtime = test_runtime();
        let _guard = runtime.enter();
        let dir = tempfile::tempdir().unwrap();
        let (state, _engine) = remote_chats_state(cx, dir.path());
        let transcript = cx.new(|cx| Transcript::new(state.clone(), cx));
        state.update(cx, |state, cx| {
            state.select_chat(Some("a".into()), cx);
            state.transcript = vec![user_message("m1")];
            state.transcript_replayed = true;
        });

        state.update(cx, |state, cx| state.select_chat(Some("b".into()), cx));
        cx.run_until_parked();
        advance(cx, LOADER_DELAY);
        assert!(transcript.read_with(cx, |this, _| this.loader_shown));

        state.update(cx, |state, cx| state.select_chat(Some("a".into()), cx));
        cx.run_until_parked();
        assert!(state.read_with(cx, |state, _| !state.transcript.is_empty()));
        assert!(transcript.read_with(cx, |this, _| !this.loader_shown && this.loading.is_none()));
        advance(cx, Duration::from_secs(5));
        assert!(transcript.read_with(cx, |this, _| !this.loader_shown));
    }

    #[gpui::test]
    fn subagent_tab_never_shows_the_conversation_loader(cx: &mut gpui::TestAppContext) {
        let runtime = test_runtime();
        let _guard = runtime.enter();
        let dir = tempfile::tempdir().unwrap();
        let (state, _engine) = remote_chats_state(cx, dir.path());
        state.update(cx, |state, cx| state.select_chat(Some("a".into()), cx));
        let subagent =
            cx.new(|cx| Transcript::for_doc(state.clone(), "subagent-doc".into(), true, cx));
        let primary = cx.new(|cx| Transcript::new(state.clone(), cx));
        cx.run_until_parked();
        advance(cx, Duration::from_secs(1));
        assert!(primary.read_with(cx, |this, _| this.loader_shown));
        assert!(subagent.read_with(cx, |this, _| !this.loader_shown && this.loading.is_none()));
    }

    #[gpui::test]
    fn side_chat_on_a_never_synced_remote_chat_has_nothing_to_load(cx: &mut gpui::TestAppContext) {
        let runtime = test_runtime();
        let _guard = runtime.enter();
        let dir = tempfile::tempdir().unwrap();
        let (parent, _engine) = remote_chats_state(cx, dir.path());
        let side_chat = |id: &str| -> space_proto::Chat {
            serde_json::from_value(serde_json::json!({
                "id": id, "parentChatId": "a", "deviceId": "omarchy",
                "archived": false, "createdAt": chrono::Utc::now(),
            }))
            .unwrap()
        };
        let side = cx.new(|cx| AppState::side_chat_state(&parent, side_chat("side"), false, cx));
        let unsaved = cx.new(|cx| AppState::side_chat_state(&parent, side_chat("new"), true, cx));
        let side_transcript = cx.new(|cx| Transcript::new(side.clone(), cx));
        let unsaved_transcript = cx.new(|cx| Transcript::new(unsaved.clone(), cx));
        cx.run_until_parked();
        advance(cx, LOADER_DELAY);
        assert_eq!(
            side_transcript.read_with(cx, |this, _| this
                .loader_shown
                .then_some(this.loading)
                .flatten()),
            None
        );
        assert!(unsaved_transcript.read_with(cx, |this, _| !this.loader_shown));
    }
}

#[cfg(feature = "appshots-fixture")]
impl Transcript {
    pub fn fixture_appshots_start(&mut self, cx: &mut Context<Self>) {
        self.list.scroll_to(gpui::ListOffset::default());
        cx.notify();
    }

    pub fn fixture_toggle_fold(&mut self, row_id: &str, cx: &mut Context<Self>) {
        self.toggle_fold(row_id.to_owned().into(), 0.0, false, cx);
        cx.notify();
    }

    pub fn fixture_tool_images(&mut self, open: bool, cx: &mut Context<Self>) {
        let now = Instant::now();
        for row in &self.rows {
            let RowKind::ToolGroup { tools, .. } = &row.kind else {
                continue;
            };
            let fold = self.folds.entry(row.id.clone()).or_default();
            fold.open = Some(open);
            for (ix, tool) in tools.iter().enumerate() {
                if chip_has_images(tool) {
                    let chip = self
                        .tool_details
                        .entry(SharedString::from(format!("{}#d{ix}", row.id)))
                        .or_default();
                    chip.open = Some(open);
                    chip.epoch += 1;
                    chip.toggled_at = Some(now);
                }
            }
        }
        self.list.remeasure();
        cx.notify();
    }

    pub fn fixture_tool_image_stats(&self) -> (usize, usize) {
        self.tool_images.stats()
    }

    pub fn fixture_image_menu(
        &mut self,
        path: String,
        action: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let devices = self.image_host(cx).0.into_iter().collect();
        self.open_image_menu(path, devices, gpui::point(px(420.), px(260.)), window, cx);
        if let Some(action) = action {
            self.dispatch_image_menu(action, cx);
        }
    }
}
