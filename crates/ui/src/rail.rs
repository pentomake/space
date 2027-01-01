use gpui::{
    AnyElement, ClickEvent, Context, ListOffset, MouseMoveEvent, Pixels, SharedString, StyledText,
    canvas, div, prelude::*, px,
};
use std::time::{Duration, Instant};

use space_doc::{MessagePart, MessageRole, SessionMessageEntry};

use crate::markdown::{Block, InlineRun, InlineStyle};
use crate::motion;
use crate::popover;
use crate::theme::Theme;
use crate::transcript::{AgentSender, ChatIdentity, Transcript};

pub const RAIL_MIN_CONTAINER_WIDTH: f32 = 768.0;

pub fn rail_visible(container_width: f32) -> bool {
    container_width >= RAIL_MIN_CONTAINER_WIDTH
}

pub const PREVIEW_PROMPT_LINES: usize = 3;
pub const PREVIEW_REPLY_LINES: usize = 4;

const PREVIEW_SOURCE_BYTES: usize = 2048;

#[derive(Debug, Clone, PartialEq)]
pub struct RailTick {
    pub message_id: String,
    pub prompt: String,

    pub sender: Option<AgentSender>,
    pub reply: Option<String>,
}

fn user_text(entry: &SessionMessageEntry) -> (String, Option<AgentSender>) {
    let raw = entry
        .parts
        .iter()
        .filter_map(|part| match part {
            MessagePart::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n\n");

    let text = crate::attachments::user_message_rail_text(
        &space_proto::annotation::annotation_display(&raw),
    );
    match crate::transcript::agent_message_sender(&text) {
        Some((sender, body)) => (body.to_owned(), Some(sender)),
        None => (text, None),
    }
}

fn first_reply_text(entries: &[SessionMessageEntry]) -> Option<String> {
    entries
        .iter()
        .find(|e| e.role == MessageRole::Assistant)
        .and_then(|entry| {
            entry.parts.iter().find_map(|part| match part {
                MessagePart::Text { text, .. } if !text.trim().is_empty() => {
                    Some(text.trim().to_string())
                }
                _ => None,
            })
        })
}

pub fn rail_ticks(
    entries: &[SessionMessageEntry],
    echoes: &[SessionMessageEntry],
) -> Vec<RailTick> {
    let mut ticks: Vec<RailTick> = Vec::new();
    for (ix, entry) in entries.iter().enumerate() {
        if entry.role != MessageRole::User {
            continue;
        }
        let (prompt, sender) = user_text(entry);
        ticks.push(RailTick {
            message_id: entry.id.clone(),
            prompt,
            sender,
            reply: first_reply_text(&entries[ix + 1..]),
        });
    }
    for echo in echoes {
        if echo.role == MessageRole::User && !ticks.iter().any(|t| t.message_id == echo.id) {
            let (prompt, sender) = user_text(echo);
            ticks.push(RailTick {
                message_id: echo.id.clone(),
                prompt,
                sender,
                reply: None,
            });
        }
    }
    ticks
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct RailKey {
    transcript: u64,
    echoes: u64,
    rows: u64,
}

#[derive(Clone)]
pub(crate) struct RailTicks {
    key: RailKey,
    pairs: std::rc::Rc<[(RailTick, usize)]>,
    ids: std::rc::Rc<[SharedString]>,
}

pub fn active_tick(tick_rows: &[usize], top_row: usize) -> Option<usize> {
    if tick_rows.is_empty() {
        return None;
    }
    match tick_rows.iter().rposition(|&row| row <= top_row) {
        Some(ix) => Some(ix),
        None => Some(0),
    }
}

pub const TICK_SPACING: f32 = 8.0;

pub const TICK_SLOT: f32 = 10.0;

pub const RAIL_HEIGHT_SHARE: f32 = 0.7;
pub const RAIL_MAX_HEIGHT: f32 = 640.0;

pub const RAIL_EDGE_FADE: f32 = 24.0;

pub const RAIL_HIT_WIDTH: f32 = 32.0;

pub fn rail_height(n: usize) -> f32 {
    n.saturating_sub(1) as f32 * TICK_SPACING
}

pub fn rail_window(content: f32, band: f32) -> f32 {
    let cap = (band * RAIL_HEIGHT_SHARE)
        .min(RAIL_MAX_HEIGHT)
        .max(TICK_SLOT * 4.0);
    content.min(cap)
}

pub fn follow_scroll(
    scroll: f32,
    window: f32,
    content: f32,
    top: f32,
    bottom: f32,
    margin: f32,
) -> f32 {
    let margin = margin.min(((window - (bottom - top)) / 2.0).max(0.0));
    let mut scroll = scroll;
    if bottom + margin > scroll + window {
        scroll = bottom + margin - window;
    }
    if top - margin < scroll {
        scroll = top - margin;
    }
    scroll.clamp(0.0, (content - window).max(0.0))
}

pub fn tick_offset(ix: usize, n: usize, height: f32) -> f32 {
    if n <= 1 {
        0.0
    } else {
        ix.min(n - 1) as f32 / (n - 1) as f32 * height
    }
}

pub fn tick_at(n: usize, height: f32, y: f32) -> Option<usize> {
    if n == 0 {
        return None;
    }
    if n == 1 || height <= 0.0 {
        return Some(0);
    }
    let progress = (y / height).clamp(0.0, 1.0);
    Some(((progress * (n - 1) as f32).round() as usize).min(n - 1))
}

pub fn tick_width(distance: Option<usize>) -> f32 {
    match distance {
        Some(0) => 24.0,
        Some(1) => 16.0,
        Some(2) => 10.0,
        _ => 8.0,
    }
}

pub fn preview_runs(source: &str) -> Vec<InlineRun> {
    let mut end = source.len().min(PREVIEW_SOURCE_BYTES);
    while !source.is_char_boundary(end) {
        end -= 1;
    }
    let tree = crate::markdown::parse_full(&source[..end]);
    let mut runs = Vec::new();
    for top in &tree.blocks {
        push_block_runs(&top.block, &mut runs);
    }
    if runs.iter().all(|run| run.text.trim().is_empty()) {
        runs = tree
            .blocks
            .iter()
            .find_map(|top| first_code_line(&top.block))
            .map(|line| InlineRun {
                text: line.to_owned(),
                style: InlineStyle {
                    code: true,
                    ..InlineStyle::default()
                },
            })
            .into_iter()
            .collect();
    }

    let mut out: Vec<InlineRun> = Vec::with_capacity(runs.len());
    let mut space = false;
    for run in runs {
        let mut text = String::with_capacity(run.text.len());
        for c in run.text.chars() {
            if c.is_whitespace() {
                space = !out.is_empty() || !text.is_empty();
            } else {
                if space {
                    if text.is_empty() {
                        out.push(InlineRun {
                            text: " ".into(),
                            style: InlineStyle::default(),
                        });
                    } else {
                        text.push(' ');
                    }
                    space = false;
                }
                text.push(c);
            }
        }
        if !text.is_empty() {
            out.push(InlineRun {
                text,
                style: run.style,
            });
        }
    }
    out
}

fn push_block_runs(block: &Block, runs: &mut Vec<InlineRun>) {
    let inline = |run: &InlineRun, bold: bool| {
        let mut style = run.style.clone();
        style.bold |= bold;
        let text = match (&style.image, style.math) {
            (Some(image), _) => image.alt.clone(),
            (None, true) => {
                style.math = false;
                style.code = true;
                format!("${}$", run.text)
            }
            (None, false) => run.text.clone(),
        };
        InlineRun { text, style }
    };
    match block {
        Block::Paragraph { runs: inlines } => runs.extend(inlines.iter().map(|r| inline(r, false))),
        Block::Heading { runs: inlines, .. } => {
            runs.extend(inlines.iter().map(|r| inline(r, true)))
        }
        Block::List { items, .. } => {
            for child in items.iter().flatten() {
                push_block_runs(child, runs);
            }
        }
        Block::CodeBlock { .. }
        | Block::Math { .. }
        | Block::BlockQuote { .. }
        | Block::Table { .. }
        | Block::Rule => return,
    }
    runs.push(InlineRun {
        text: " ".into(),
        style: InlineStyle::default(),
    });
}

fn first_code_line(block: &Block) -> Option<&str> {
    match block {
        Block::CodeBlock { code, .. } => code.lines().map(str::trim).find(|line| !line.is_empty()),
        Block::BlockQuote { children } => children.iter().find_map(first_code_line),
        Block::List { items, .. } => items.iter().flatten().find_map(first_code_line),
        _ => None,
    }
}

fn preview_text(source: &str, color: gpui::Hsla, theme: &Theme) -> Option<AnyElement> {
    use crate::markdown::render;
    let runs = preview_runs(source);
    if runs.is_empty() {
        return None;
    }
    let mut theme = theme.clone();
    theme.text = color;
    let flat = render::flatten_runs(&runs, &theme, false);
    let styled = StyledText::new(flat.text).with_runs(flat.runs);
    let layout = styled.layout().clone();
    let wash = render::inline_code_wash(&theme);
    let code_ranges = flat.code_ranges;
    div()
        .relative()
        .child(
            canvas(
                |_, _, _| {},
                move |_, _, window, _| {
                    for range in &code_ranges {
                        for rect in render::range_rects(
                            &layout,
                            range,
                            render::INLINE_CODE_PAD_X,
                            render::INLINE_CODE_INSET_Y / 2.0,
                        ) {
                            window.paint_quad(gpui::fill(rect, wash).corner_radii(px(3.5)));
                        }
                    }
                },
            )
            .absolute()
            .size_full(),
        )
        .child(styled)
        .into_any_element()
        .into()
}

#[derive(Debug, Clone)]
pub struct GlideTimeline {
    eased_prev: f32,
}

impl Default for GlideTimeline {
    fn default() -> Self {
        Self::new()
    }
}

impl GlideTimeline {
    pub fn new() -> Self {
        Self { eased_prev: 0.0 }
    }

    pub fn step(&mut self, eased: f32) -> f32 {
        let eased = eased.clamp(self.eased_prev, 1.0);
        let denom = 1.0 - self.eased_prev;
        let frac = if denom <= 1e-6 {
            1.0
        } else {
            (eased - self.eased_prev) / denom
        };
        self.eased_prev = eased;
        frac.clamp(0.0, 1.0)
    }
}

fn scroll_trace_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var("SPACE_SCROLL_TRACE").is_ok_and(|v| !v.is_empty() && v != "0")
    })
}

impl Transcript {
    pub fn scroll_to_row(&mut self, target: usize, cx: &mut Context<Self>) {
        self.begin_scroll_navigation();

        let inset = Self::own_send_inset(target);
        let landing = ListOffset {
            item_ix: target,
            offset_in_item: px(-inset),
        };
        if motion::reduced_motion(cx) {
            self.list_state().scroll_to(landing);
            cx.notify();
            return;
        }
        self.set_scroll_task(cx.spawn(async move |this, cx| {
            let started = Instant::now();
            let total = motion::SCROLL_GLIDE.total().mul_f32(motion::speed_scale());
            let mut timeline = GlideTimeline::new();
            let mut height_ema: Option<f32> = None;
            let trace = scroll_trace_enabled();
            let frames = (total.as_millis() / 16) as usize + 90;
            for _ in 0..frames {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let raw = (started.elapsed().as_secs_f32() / total.as_secs_f32()).min(1.0);
                let eased = motion::SCROLL_GLIDE.curve.eval(raw);
                let frac = timeline.step(eased);
                let done = this.update(cx, |t, cx| {
                    let list = t.list_state().clone();
                    if raw >= 1.0 {
                        list.scroll_to(landing);
                        cx.notify();
                        return true;
                    }

                    let viewport = f32::from(list.viewport_bounds().size.height);
                    if t.is_glued() && viewport > 0.0 {
                        list.scroll_by(px(-(viewport + 0.5)));
                    }
                    let top = list.logical_scroll_top();
                    let top_height = list
                        .bounds_for_item(top.item_ix)
                        .map(|b| f32::from(b.size.height).max(1.0));

                    if viewport > 0.0 {
                        let bottom = f32::from(list.viewport_bounds().bottom());
                        let mut ix = top.item_ix;
                        let mut count = 0.0f32;
                        while let Some(b) = list.bounds_for_item(ix) {
                            if f32::from(b.top()) >= bottom {
                                break;
                            }
                            count += 1.0;
                            ix += 1;
                        }
                        if count > 0.0 {
                            let mean = viewport / count;
                            let ema = height_ema.get_or_insert(mean);
                            *ema += 0.5 * (mean - *ema);
                        }
                    }
                    if height_ema.is_none() {
                        height_ema = top_height;
                    }

                    let here = top.item_ix as f32
                        + top_height
                            .map(|h| (f32::from(top.offset_in_item) / h).clamp(0.0, 1.0))
                            .unwrap_or(0.0);
                    if trace {
                        tracing::warn!(
                            ms = started.elapsed().as_millis() as u64,
                            eased,
                            here,
                            dist = t.distance_from_bottom(),
                            "scroll-glide"
                        );
                    }

                    if target < top.item_ix {
                        let goal = (target as f32 - height_ema.map_or(0.0, |h| inset / h.max(1.0)))
                            .max(0.0);
                        let next = here - frac * (here - goal);

                        let step_px = (here - next) * height_ema.unwrap_or(0.0);
                        if step_px > 0.0 && step_px <= crate::transcript::OVERDRAW_PX * 0.8 {
                            list.scroll_by(px(-step_px));
                            cx.notify();
                            return false;
                        }
                        let ix = (next.floor().max(0.0) as usize).min(top.item_ix);
                        let within = next - ix as f32;
                        let offset = if ix == top.item_ix {
                            top_height
                                .map(|h| (within * h).min(f32::from(top.offset_in_item)))
                                .unwrap_or(0.0)
                        } else {
                            within * height_ema.unwrap_or(0.0)
                        };
                        list.scroll_to(ListOffset {
                            item_ix: ix,
                            offset_in_item: px(offset),
                        });
                        cx.notify();
                        return false;
                    }
                    match list.bounds_for_item(target) {
                        Some(bounds) => {
                            let delta =
                                f32::from(bounds.top() - list.viewport_bounds().top()) - inset;
                            list.scroll_by(px(frac * delta));
                        }
                        None => {
                            let next = here + frac * (target as f32 - here);
                            let ix = (next.floor().max(0.0) as usize).min(target);
                            let within = next - ix as f32;
                            list.scroll_to(ListOffset {
                                item_ix: ix,
                                offset_in_item: px(within * height_ema.unwrap_or(0.0)),
                            });
                        }
                    }
                    cx.notify();
                    false
                });
                match done {
                    Ok(true) | Err(_) => return,
                    Ok(false) => {}
                }
            }

            this.update(cx, |t, cx| {
                t.list_state().scroll_to(landing);
                cx.notify();
            })
            .ok();
        }));
    }

    fn row_span(&self, row: usize) -> Option<(f32, f32)> {
        let list = self.list_state();
        if let Some(bounds) = list.bounds_for_item(row) {
            return Some((f32::from(bounds.top()), f32::from(bounds.bottom())));
        }
        if !self.is_glued() {
            return None;
        }
        let end = list.offset_for_item(list.item_count());
        let bottom = f32::from(list.viewport_bounds().bottom());
        let top = bottom - f32::from(end - list.offset_for_item(row));
        let row_bottom = bottom - f32::from(end - list.offset_for_item(row + 1));
        (row_bottom > top).then_some((top, row_bottom))
    }

    fn rail_pairs(&mut self, cx: &mut Context<Self>) -> RailTicks {
        use std::hash::{Hash, Hasher};
        let (transcript, echoes) = {
            let state = self.state_entity().read(cx);
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            for echo in state.pending_echoes() {
                echo.id.hash(&mut hasher);
                echo.parts.len().hash(&mut hasher);
            }
            (state.transcript_revision, hasher.finish())
        };
        let key = RailKey {
            transcript,
            echoes,
            rows: self.rows_revision(),
        };
        if let Some(cached) = self.rail_ticks_mut().as_ref()
            && cached.key == key
        {
            return cached.clone();
        }
        let ticks = {
            let state = self.state_entity().read(cx);
            rail_ticks(&state.transcript, state.pending_echoes())
        };

        let rows: std::collections::HashMap<&str, usize> = self
            .rows()
            .iter()
            .enumerate()
            .map(|(ix, row)| (row.id.as_ref(), ix))
            .collect();
        let pairs: std::rc::Rc<[(RailTick, usize)]> = ticks
            .into_iter()
            .filter_map(|tick| {
                let row = *rows.get(tick.message_id.as_str())?;
                Some((tick, row))
            })
            .collect();
        let ids = pairs
            .iter()
            .map(|(tick, _)| SharedString::from(tick.message_id.clone()))
            .collect();
        let ticks = RailTicks { key, pairs, ids };
        *self.rail_ticks_mut() = Some(ticks.clone());
        ticks
    }

    pub fn render_rail(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if !self.rail_enabled() {
            return gpui::Empty.into_any_element();
        }
        let RailTicks { pairs, ids, .. } = self.rail_pairs(cx);

        if pairs.len() < 2 {
            return gpui::Empty.into_any_element();
        }
        let tick_rows: Vec<usize> = pairs.iter().map(|(_, row)| *row).collect();

        let read_top = f32::from(self.list_state().viewport_bounds().top())
            + crate::transcript::OWN_SEND_TOP_INSET_PX
            + 0.5;
        let top_row = if self.is_glued() {
            (0..self.rows().len())
                .rev()
                .find(|&row| self.row_span(row).is_some_and(|(top, _)| top <= read_top))
                .unwrap_or(0)
        } else {
            let mut top_row = self.list_state().logical_scroll_top().item_ix;
            while let Some(bounds) = self.list_state().bounds_for_item(top_row + 1) {
                if f32::from(bounds.top()) <= read_top {
                    top_row += 1;
                } else {
                    break;
                }
            }
            top_row
        };
        let active = active_tick(&tick_rows, top_row);

        let viewport = self.list_state().viewport_bounds();
        let view_top = f32::from(viewport.top()) + crate::transcript::OWN_SEND_TOP_INSET_PX;
        let view_bottom = f32::from(viewport.bottom()) - self.bottom_clearance();
        let in_view: Vec<bool> = tick_rows
            .iter()
            .map(|&row| {
                self.row_span(row)
                    .is_some_and(|(top, bottom)| bottom > view_top && top < view_bottom)
            })
            .collect();
        let any_in_view = in_view.iter().any(|&v| v);
        let n = pairs.len();
        let lit: Vec<bool> = (0..n)
            .map(|ix| in_view[ix] || (!any_in_view && active == Some(ix)))
            .collect();
        let hover = self.rail_hover().filter(|&ix| ix < n);
        let theme = Theme::of(cx).clone();

        let band_top = crate::transcript::OWN_SEND_TOP_INSET_PX;
        let band_bottom = self.bottom_clearance();
        let viewport_h = match f32::from(viewport.size.height) {
            h if h > 0.0 => h,
            _ => 600.0,
        };
        let height = rail_height(n);
        let content = height + TICK_SLOT;
        let window_h = rail_window(content, viewport_h - band_top - band_bottom);
        let scrolls = content > window_h + 0.5;

        let first_lit = lit.iter().position(|&l| l);
        let last_lit = lit.iter().rposition(|&l| l);
        if let (true, None, Some(first), Some(last)) = (scrolls, hover, first_lit, last_lit) {
            let key = (ids[first].clone(), ids[last].clone());
            if self.rail_followed_mut().as_ref() != Some(&key) {
                let scroll = self.rail_scroll().clone();
                let target = follow_scroll(
                    -f32::from(scroll.offset().y),
                    window_h,
                    content,
                    tick_offset(first, n, height),
                    tick_offset(last, n, height) + TICK_SLOT,
                    RAIL_EDGE_FADE,
                );
                scroll.set_offset(gpui::point(px(0.0), px(-target)));
                *self.rail_followed_mut() = Some(key);
            }
        }
        let rail_scroll = self.rail_scroll().clone();
        let bounds_cell = self.rail_bounds().clone();
        let tick_under = {
            let bounds_cell = bounds_cell.clone();
            move |y: Pixels| {
                let bounds = bounds_cell.get()?;
                tick_at(n, height, f32::from(y - bounds.top()) - TICK_SLOT / 2.0)
            }
        };
        let move_under = tick_under.clone();

        let shown = scrolls.then(|| {
            let top = -f32::from(rail_scroll.offset().y);
            (top - TICK_SLOT, top + window_h + TICK_SLOT)
        });

        let mut sender = hover
            .and_then(|ix| pairs.get(ix))
            .and_then(|(tick, _)| tick.sender.as_ref())
            .map(|sender| {
                crate::transcript::chat_identity(
                    self.state_entity().read(cx),
                    Some(sender.chat_id.as_ref()),
                    &sender.title,
                )
            });
        let ticks = pairs
            .iter()
            .enumerate()
            .filter(|(ix, _)| {
                shown.is_none_or(|(top, bottom)| {
                    let at = tick_offset(*ix, n, height);
                    at >= top && at <= bottom
                })
            })
            .map(|(ix, (tick, _))| {
                let distance = hover.map(|h| h.abs_diff(ix));
                let bar_color = if distance == Some(0) || lit[ix] {
                    theme.text.opacity(0.8)
                } else {
                    crate::theme::ink(0.16)
                };
                let card: Option<AnyElement> = (distance == Some(0)).then(|| {
                    let theme = theme.for_popup();

                    let sender = sender.take().map(|ChatIdentity { title, mark, .. }| {
                        div()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .text_size(crate::typography::ui_rems(11.0))
                            .text_color(theme.text_muted)
                            .child(div().flex_none().child("Message from"))
                            .child(crate::transcript::caption_label(
                                title,
                                Some(mark),
                                theme.text_muted,
                            ))
                    });
                    let prompt = preview_text(&tick.prompt, theme.text, &theme);
                    let reply = tick
                        .reply
                        .as_deref()
                        .and_then(|reply| preview_text(reply, theme.text_muted, &theme));
                    let card = popover::popover_card(&theme)
                        .w(px(280.0))
                        .p(px(Theme::SPACE_SM))
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .children(sender)
                        .when_some(prompt, |el, prompt| {
                            el.child(
                                div()
                                    .text_size(crate::typography::ui_rems(12.0))
                                    .text_color(theme.text)
                                    .line_clamp(PREVIEW_PROMPT_LINES)
                                    .text_ellipsis()
                                    .child(prompt),
                            )
                        })
                        .when_some(reply, |el, reply| {
                            el.child(
                                div()
                                    .text_size(crate::typography::ui_rems(11.0))
                                    .text_color(theme.text_muted)
                                    .line_clamp(PREVIEW_REPLY_LINES)
                                    .text_ellipsis()
                                    .child(reply),
                            )
                        });

                    crate::frost::frosted(12.0, crate::frost::MENU_BLUR, card).into_any_element()
                });
                div()
                    .absolute()
                    .left_0()
                    .top(px(tick_offset(ix, n, height)))
                    .h(px(TICK_SLOT))
                    .w_full()
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .h(px(2.0))
                            .w(px(tick_width(distance)))
                            .rounded(px(1.0))
                            .bg(bar_color),
                    )
                    .when_some(card, |el, card| {
                        el.child(
                            div().absolute().left_0().top(px(TICK_SLOT / 2.0)).child(
                                gpui::deferred(
                                    gpui::anchored()
                                        .anchor(gpui::Anchor::LeftCenter)
                                        .snap_to_window_with_margin(px(8.0))
                                        .child(div().pl(px(RAIL_HIT_WIDTH + 4.0)).child(card)),
                                ),
                            ),
                        )
                    })
            });

        let stack = div()
            .id("rail-ticks")
            .relative()
            .w_full()
            .h(px(content))
            .cursor_pointer()
            .child(
                canvas(
                    move |bounds, _, _| bounds_cell.set(Some(bounds)),
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                let ix = move_under(event.position.y);
                if this.rail_hover() != ix {
                    this.set_rail_hover(ix);
                    cx.notify();
                }
            }))
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if !*hovered && this.rail_hover().is_some() {
                    this.set_rail_hover(None);
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                let ix = match event {
                    ClickEvent::Mouse(_) => tick_under(event.position().y),
                    _ => None,
                }
                .or(this.rail_hover());

                let Some(id) = ix.and_then(|ix| ids.get(ix)) else {
                    return;
                };
                if let Some(row) = this.rows().iter().position(|r| r.id == *id) {
                    this.scroll_to_row(row, cx);
                }
            }))
            .children(ticks);
        let body = if scrolls {
            crate::edge_fade::edge_faded(
                RAIL_EDGE_FADE,
                true,
                true,
                div()
                    .id("rail-scroll")
                    .w_full()
                    .h(px(window_h))
                    .overflow_y_scroll()
                    .track_scroll(&rail_scroll)
                    .child(stack),
            )
            .fade_overflow_y(&rail_scroll)
            .into_any_element()
        } else {
            stack.into_any_element()
        };

        div()
            .absolute()
            .left(px(16.0))
            .top(px(band_top))
            .bottom(px(band_bottom))
            .w(px(RAIL_HIT_WIDTH))
            .flex()
            .flex_col()
            .justify_center()
            .child(
                div()
                    .id("rail")
                    .w_full()
                    .when(scrolls, |rail| {
                        rail.on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                    })
                    .child(body),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use space_doc::MessageStatus;

    fn entry(id: &str, role: MessageRole, text: &str) -> SessionMessageEntry {
        SessionMessageEntry {
            id: id.into(),
            role,
            parts: vec![MessagePart::Text {
                id: "t0".into(),
                text: text.into(),
            }],
            created_at: 0,
            device_id: "d".into(),
            status: Some(MessageStatus::Complete),
            continuation_of: None,
            duration_ms: None,
        }
    }

    #[test]
    fn rail_keeps_natural_spacing_and_windows_long_stacks() {
        assert_eq!(rail_height(2), TICK_SPACING);
        assert_eq!(rail_height(10), 9.0 * TICK_SPACING);

        assert_eq!(rail_height(500), 499.0 * TICK_SPACING);
        assert_eq!(rail_height(1), 0.0);

        assert_eq!(rail_window(90.0, 700.0), 90.0);
        assert_eq!(rail_window(4000.0, 700.0), 490.0);
        assert_eq!(rail_window(4000.0, 2000.0), RAIL_MAX_HEIGHT);

        assert_eq!(rail_window(4000.0, 0.0), TICK_SLOT * 4.0);
    }

    #[test]
    fn follow_scroll_moves_least_and_clears_the_fade() {
        assert_eq!(
            follow_scroll(100.0, 200.0, 1000.0, 150.0, 160.0, 24.0),
            100.0
        );

        assert_eq!(follow_scroll(0.0, 200.0, 1000.0, 400.0, 410.0, 24.0), 234.0);

        assert_eq!(
            follow_scroll(500.0, 200.0, 1000.0, 300.0, 310.0, 24.0),
            276.0
        );

        assert_eq!(follow_scroll(0.0, 200.0, 1000.0, 400.0, 700.0, 24.0), 400.0);

        assert_eq!(
            follow_scroll(0.0, 200.0, 1000.0, 990.0, 1000.0, 24.0),
            800.0
        );
        assert_eq!(follow_scroll(300.0, 200.0, 1000.0, 0.0, 10.0, 24.0), 0.0);
    }

    #[test]
    fn tick_offsets_spread_evenly_end_to_end() {
        assert_eq!(tick_offset(0, 5, 40.0), 0.0);
        assert_eq!(tick_offset(2, 5, 40.0), 20.0);
        assert_eq!(tick_offset(4, 5, 40.0), 40.0);
        assert_eq!(tick_offset(0, 1, 40.0), 0.0);
    }

    #[test]
    fn pointer_maps_to_every_tick() {
        for n in [2usize, 7, 12, 13, 80, 300] {
            let height = rail_height(n);
            for ix in 0..n {
                let y = tick_offset(ix, n, height);
                assert_eq!(tick_at(n, height, y), Some(ix), "n={n} ix={ix}");
            }
        }

        assert_eq!(tick_at(5, 32.0, -20.0), Some(0));
        assert_eq!(tick_at(5, 32.0, 99.0), Some(4));
        assert_eq!(tick_at(0, 32.0, 0.0), None);
        assert_eq!(tick_at(1, 0.0, 5.0), Some(0));
    }

    #[test]
    fn fisheye_widths_fall_off_from_hover() {
        assert_eq!(tick_width(Some(0)), 24.0);
        assert!(tick_width(Some(1)) < tick_width(Some(0)));
        assert!(tick_width(Some(2)) < tick_width(Some(1)));
        assert_eq!(tick_width(Some(3)), tick_width(None));
    }

    #[test]
    fn ticks_map_user_prompts_with_reply_openings() {
        let entries = vec![
            entry("u1", MessageRole::User, "first question"),
            entry("a1", MessageRole::Assistant, "first answer"),
            entry("u2", MessageRole::User, "second question"),
            entry("a2", MessageRole::Assistant, "second answer"),
        ];
        let ticks = rail_ticks(&entries, &[]);
        assert_eq!(ticks.len(), 2);
        assert_eq!(ticks[0].message_id, "u1");
        assert_eq!(ticks[0].prompt, "first question");
        assert_eq!(ticks[0].reply.as_deref(), Some("first answer"));
        assert_eq!(ticks[1].reply.as_deref(), Some("second answer"));
    }

    #[test]
    fn ticks_include_echoes_deduped() {
        let entries = vec![entry("u1", MessageRole::User, "sent")];
        let echoes = vec![
            entry("u1", MessageRole::User, "sent"),
            entry("u2", MessageRole::User, "pending"),
        ];
        let ticks = rail_ticks(&entries, &echoes);
        assert_eq!(ticks.len(), 2);
        assert_eq!(ticks[1].message_id, "u2");
        assert_eq!(ticks[1].reply, None);
    }

    #[test]
    fn tick_without_reply_yet() {
        let entries = vec![
            entry("u1", MessageRole::User, "q"),
            entry("a1", MessageRole::Assistant, "reply to first"),
            entry("u2", MessageRole::User, "latest"),
        ];
        let ticks = rail_ticks(&entries, &[]);

        assert_eq!(ticks[1].reply, None);

        assert!(rail_ticks(&[], &[]).is_empty());
    }

    #[test]
    fn active_tick_tracks_viewport_top() {
        let tick_rows = [0, 5, 9];
        assert_eq!(active_tick(&tick_rows, 0), Some(0));
        assert_eq!(active_tick(&tick_rows, 4), Some(0));
        assert_eq!(active_tick(&tick_rows, 5), Some(1));
        assert_eq!(active_tick(&tick_rows, 8), Some(1));
        assert_eq!(active_tick(&tick_rows, 100), Some(2));

        assert_eq!(active_tick(&[3, 7], 1), Some(0));
        assert_eq!(active_tick(&[], 4), None);
    }

    #[test]
    fn rail_width_gate() {
        assert!(rail_visible(768.0));
        assert!(rail_visible(1200.0));
        assert!(!rail_visible(767.9));
        assert!(!rail_visible(0.0));
    }

    #[test]
    fn glide_timeline_matches_absolute_eased_interpolation() {
        let curve = motion::SCROLL_GLIDE.curve;
        let mut timeline = GlideTimeline::new();
        let (start, target) = (1000.0f32, 0.0f32);
        let mut pos = start;
        for i in 1..=60 {
            let t = i as f32 / 60.0;
            let eased = curve.eval(t);
            let frac = timeline.step(eased);
            pos -= frac * (pos - target);
            let absolute = start + eased * (target - start);
            assert!(
                (pos - absolute).abs() < 0.05,
                "frame {i}: pos {pos} != absolute {absolute}"
            );
        }
        assert_eq!(pos, target);
    }

    #[test]
    fn glide_timeline_survives_remaining_distance_reestimate() {
        let curve = motion::SCROLL_GLIDE.curve;
        let mut timeline = GlideTimeline::new();
        let mut pos = 500.0f32;
        let mut prev_frac = 0.0f32;
        for i in 1..=60 {
            let t = i as f32 / 60.0;
            let frac = timeline.step(curve.eval(t));
            if i == 30 {
                pos *= 2.0;
            }
            pos -= frac * pos;

            assert!((0.0..=1.0).contains(&frac));
            if i > 1 && i < 55 {
                assert!(frac >= prev_frac - 0.05, "frame {i}: frac regressed");
            }
            prev_frac = frac;
        }
        assert_eq!(pos, 0.0);
    }

    #[test]
    fn glide_timeline_step_clamps() {
        let mut timeline = GlideTimeline::new();
        assert_eq!(timeline.step(0.4), 0.4);
        assert_eq!(timeline.step(0.3), 0.0);
        assert_eq!(timeline.step(1.0), 1.0);
        assert_eq!(timeline.step(1.0), 1.0);
    }

    #[test]
    fn glide_first_frame_is_gentle() {
        let spec = motion::SCROLL_GLIDE;
        assert_eq!(spec.duration_ms, 500);
        let first = spec.curve.eval(16.0 / 500.0);
        assert!(first < 0.02, "first frame covered {first} of the distance");

        let mid = spec.curve.eval(0.5);
        assert!((mid - 0.5).abs() < 0.01);
    }

    #[test]
    fn previews_render_markdown_as_one_line_of_prose() {
        let runs = preview_runs("Use **bold** and `code`.\n\n- one\n- *two*");
        let text: String = runs.iter().map(|run| run.text.as_str()).collect();
        assert_eq!(text, "Use bold and code. one two");
        let style = |needle: &str| &runs.iter().find(|run| run.text == needle).unwrap().style;
        assert!(style("bold").bold);
        assert!(style("code").code);
        assert!(style("two").italic);

        assert!(
            runs.iter()
                .filter(|run| run.style != InlineStyle::default())
                .all(|run| !run.text.starts_with(' ') && !run.text.ends_with(' '))
        );

        assert!(!text.contains('*') && !text.contains('`'));

        let runs = preview_runs("  padded\nlines  ");
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].text, "padded lines");

        let long = "é".repeat(PREVIEW_SOURCE_BYTES);
        assert!(!preview_runs(&long).is_empty());

        let runs = preview_runs("area $x^2$");
        assert_eq!(runs.last().unwrap().text, "$x^2$");
        assert!(runs.last().unwrap().style.code);
    }

    #[test]
    fn previews_leave_out_blocks_that_are_not_prose() {
        let text = |source: &str| -> String {
            preview_runs(source)
                .iter()
                .map(|run| run.text.as_str())
                .collect()
        };
        let source = "Run this:\n\n```sh\ncargo test\n```\n\n> quoted\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n$$x$$\n\n---\n\nthen report.";
        assert_eq!(text(source), "Run this: then report.");

        assert_eq!(text("- step\n\n  ```\n  make\n  ```"), "step");

        let runs = preview_runs("```rust\n\nfn main() {\n}\n```");
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].text, "fn main() {");
        assert!(runs[0].style.code);

        assert!(preview_runs("---").is_empty());
    }

    #[test]
    fn agent_sent_prompts_carry_their_sender() {
        let id = "c563133c-2825-4056-8d1e-4b2a18c210ae";
        let routed = format!(
            "[Message from Space chat Harden Orbit (c563133c). Reply to it with the Space `send_message` tool, chat {id}.]\n\nYou own the **soak**."
        );
        let entries = vec![
            entry("u1", MessageRole::User, &routed),
            entry("u2", MessageRole::User, "plain"),
        ];
        let ticks = rail_ticks(&entries, &[]);
        let sender = ticks[0].sender.as_ref().unwrap();
        assert_eq!(sender.chat_id.as_ref(), id);
        assert_eq!(sender.title.as_ref(), "Harden Orbit");
        assert_eq!(ticks[0].prompt, "You own the **soak**.");
        assert!(ticks[1].sender.is_none());
    }
}
