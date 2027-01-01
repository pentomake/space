use std::cell::RefCell;
use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui::{
    Animation, AnimationElement, App, ElementId, EntityId, Global, Hsla, IntoElement, Rgba,
    SharedString, Styled, Window, px,
};
use serde::{Deserialize, Serialize};

pub use gpui::AnimationExt;

const PULSE_TICK: Duration = Duration::from_millis(33);

const PULSE_LEASE: Duration = Duration::from_millis(300);

struct PulseClock {
    epoch: Instant,
    leases: HashMap<EntityId, PulseLease>,
    tick: u64,
    running: bool,
}

struct PulseLease {
    until: Instant,
    stride: u64,
}

impl PulseLease {
    fn renew(&mut self, now: Instant, stride: u64) {
        self.until = now + PULSE_LEASE;
        self.stride = self.stride.min(stride);
    }

    fn take_tick(&mut self, tick: u64) -> bool {
        if !tick.is_multiple_of(self.stride) {
            return false;
        }

        self.stride = u64::MAX;
        true
    }
}

impl Global for PulseClock {}

impl Default for PulseClock {
    fn default() -> Self {
        Self {
            epoch: Instant::now(),
            leases: HashMap::new(),
            tick: 0,
            running: false,
        }
    }
}

pub fn pulse_delta(spec: &MotionSpec, view: EntityId, cx: &mut App) -> f32 {
    pulse_delta_every(spec, view, 1, cx)
}

pub fn pulse_delta_slow(spec: &MotionSpec, view: EntityId, cx: &mut App) -> f32 {
    pulse_delta_every(spec, view, 2, cx)
}

fn pulse_delta_every(spec: &MotionSpec, view: EntityId, stride: u64, cx: &mut App) -> f32 {
    if cx.reduce_motion() {
        return 0.0;
    }
    pulse_lease_every(view, stride, cx);
    pulse_phase(spec, cx)
}

fn pulse_phase(spec: &MotionSpec, cx: &mut App) -> f32 {
    let clock = cx.default_global::<PulseClock>();
    (clock.epoch.elapsed().as_secs_f32() / spec.total().as_secs_f32()).fract()
}

#[derive(Clone, Copy)]
pub struct ActivityPulse {
    phase: f32,
    subtle: bool,
}

impl ActivityPulse {
    pub fn opacity(&self, cell_phase: f32, dim: f32) -> f32 {
        if self.subtle {
            0.6 + 0.2 * pulse_wave(self.phase)
        } else {
            gspin_opacity(self.phase + cell_phase, dim)
        }
    }
}

pub fn activity_pulse(view: EntityId, cx: &mut App) -> ActivityPulse {
    activity_pulse_every(view, 1, cx)
}

pub fn activity_pulse_slow(view: EntityId, cx: &mut App) -> ActivityPulse {
    activity_pulse_every(view, 2, cx)
}

fn activity_pulse_every(view: EntityId, stride: u64, cx: &mut App) -> ActivityPulse {
    let subtle = cx.reduce_motion();
    let animate = !subtle
        || cx.try_global::<MotionState>().is_some_and(|state| {
            state.preference == ReduceMotion::System
                && state.system
                && !(state.pause_in_background && !state.active)
        });
    let phase = if animate {
        schedule_pulse_every(view, if subtle { 2 } else { stride }, cx);
        pulse_phase(if subtle { &SPACE_PULSE } else { &GRADIENT_SPIN }, cx)
    } else {
        0.0
    };
    ActivityPulse { phase, subtle }
}

pub fn spin_phase(view: EntityId, period: Duration, cx: &mut App) -> Option<f32> {
    if cx.reduce_motion() {
        return None;
    }
    schedule_pulse_every(view, 1, cx);
    let clock = cx.default_global::<PulseClock>();
    Some((clock.epoch.elapsed().as_secs_f32() / period.as_secs_f32()).fract())
}

pub fn pulse_lease(view: EntityId, cx: &mut App) {
    pulse_lease_every(view, 1, cx);
}

fn pulse_lease_every(view: EntityId, stride: u64, cx: &mut App) {
    if cx.reduce_motion() {
        return;
    }
    schedule_pulse_every(view, stride, cx);
}

fn schedule_pulse_every(view: EntityId, stride: u64, cx: &mut App) {
    let clock = cx.default_global::<PulseClock>();
    let now = Instant::now();
    clock
        .leases
        .entry(view)
        .or_insert(PulseLease {
            until: now + PULSE_LEASE,
            stride,
        })
        .renew(now, stride);
    if !clock.running {
        clock.running = true;
        cx.spawn(async move |cx| {
            #[cfg(windows)]
            let mut precise_clock = if cx
                .background_executor()
                .scheduler_executor()
                .scheduler()
                .as_test()
                .is_none()
            {
                windows_pulse::Clock::new(PULSE_TICK)
            } else {
                None
            };
            loop {
                #[cfg(windows)]
                let precise_tick = if let Some(clock) = precise_clock.as_mut() {
                    clock.tick().await
                } else {
                    false
                };
                #[cfg(not(windows))]
                let precise_tick = false;
                if !precise_tick {
                    cx.background_executor().timer(PULSE_TICK).await;
                }
                let parked = cx.update(|cx| {
                    let clock = cx.default_global::<PulseClock>();
                    let now = Instant::now();
                    clock.leases.retain(|_, lease| lease.until > now);
                    if clock.leases.is_empty() {
                        clock.running = false;
                        return true;
                    }
                    clock.tick = clock.tick.wrapping_add(1);
                    let tick = clock.tick;
                    let views: Vec<EntityId> = clock
                        .leases
                        .iter_mut()
                        .filter_map(|(view, lease)| lease.take_tick(tick).then_some(*view))
                        .collect();
                    for view in views {
                        cx.notify(view);
                    }
                    false
                });
                if parked {
                    break;
                }
            }
        })
        .detach();
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CubicBezier {
    pub x1: f32,
    pub y1: f32,
    pub x2: f32,
    pub y2: f32,
}

impl CubicBezier {
    pub const fn new(x1: f32, y1: f32, x2: f32, y2: f32) -> Self {
        Self { x1, y1, x2, y2 }
    }

    fn coefficients(a: f32, b: f32) -> (f32, f32, f32) {
        let c = 3.0 * a;
        let bb = 3.0 * (b - a) - c;
        let aa = 1.0 - c - bb;
        (aa, bb, c)
    }

    fn sample_x(&self, t: f32) -> f32 {
        let (a, b, c) = Self::coefficients(self.x1, self.x2);
        ((a * t + b) * t + c) * t
    }

    fn sample_y(&self, t: f32) -> f32 {
        let (a, b, c) = Self::coefficients(self.y1, self.y2);
        ((a * t + b) * t + c) * t
    }

    fn sample_x_derivative(&self, t: f32) -> f32 {
        let (a, b, c) = Self::coefficients(self.x1, self.x2);
        (3.0 * a * t + 2.0 * b) * t + c
    }

    fn solve_t_for_x(&self, x: f32) -> f32 {
        let mut t = x;
        for _ in 0..8 {
            let err = self.sample_x(t) - x;
            if err.abs() < 1e-6 {
                return t;
            }
            let d = self.sample_x_derivative(t);
            if d.abs() < 1e-6 {
                break;
            }
            t -= err / d;
        }

        let (mut lo, mut hi) = (0.0_f32, 1.0_f32);
        for _ in 0..32 {
            let mid = (lo + hi) / 2.0;
            if self.sample_x(mid) < x {
                lo = mid
            } else {
                hi = mid
            }
        }
        (lo + hi) / 2.0
    }

    pub fn eval(&self, x: f32) -> f32 {
        if x <= 0.0 {
            return 0.0;
        }
        if x >= 1.0 {
            return 1.0;
        }

        self.sample_y(self.solve_t_for_x(x)).clamp(0.0, 1.0)
    }

    pub fn easing(self) -> impl Fn(f32) -> f32 + 'static {
        move |x| self.eval(x)
    }
}

pub const EASE_OUT_EXPO: CubicBezier = CubicBezier::new(0.16, 1.0, 0.3, 1.0);

pub const EASE_OUT: CubicBezier = CubicBezier::new(0.0, 0.0, 0.58, 1.0);

pub const EASE: CubicBezier = CubicBezier::new(0.25, 0.1, 0.25, 1.0);

pub const EASE_OUT_QUINT: CubicBezier = CubicBezier::new(0.22, 1.0, 0.36, 1.0);

pub const EASE_RESORT: CubicBezier = EASE_OUT_QUINT;

pub const EASE_IN_OUT: CubicBezier = CubicBezier::new(0.42, 0.0, 0.58, 1.0);

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MotionSpec {
    pub duration_ms: u64,
    pub delay_ms: u64,
    pub curve: CubicBezier,
}

impl MotionSpec {
    pub const fn new(duration_ms: u64, curve: CubicBezier) -> Self {
        Self {
            duration_ms,
            delay_ms: 0,
            curve,
        }
    }

    pub const fn with_delay(mut self, delay_ms: u64) -> Self {
        self.delay_ms = delay_ms;
        self
    }

    pub fn total(&self) -> Duration {
        Duration::from_millis(self.delay_ms + self.duration_ms)
    }

    pub fn progress(&self, raw_delta: f32) -> f32 {
        let total = (self.delay_ms + self.duration_ms) as f32;
        if total <= 0.0 || self.duration_ms == 0 {
            return 1.0;
        }
        let t =
            (raw_delta.clamp(0.0, 1.0) * total - self.delay_ms as f32) / self.duration_ms as f32;
        self.curve.eval(t.clamp(0.0, 1.0))
    }

    pub fn animation(&self) -> Animation {
        let spec = *self;
        Animation::new(spec.total().mul_f32(speed_scale())).with_easing(move |d| spec.progress(d))
    }

    pub fn repeating(&self) -> Animation {
        Animation::new(self.total()).repeat()
    }
}

pub const FADE_IN: MotionSpec = MotionSpec::new(500, EASE_OUT_EXPO);

pub const FADE_QUICK: MotionSpec = MotionSpec::new(150, EASE);

pub const WALLPAPER_CROSSFADE: MotionSpec =
    MotionSpec::new(180, CubicBezier::new(1.0 / 3.0, 1.0, 2.0 / 3.0, 1.0));

pub const MENU_IN: MotionSpec = MotionSpec::new(140, EASE);

pub const MENU_OUT: MotionSpec = MotionSpec::new(100, EASE);

pub const DIALOG_IN: MotionSpec = MotionSpec::new(180, EASE);

pub const SPLASH_OUT: MotionSpec = MotionSpec::new(500, EASE).with_delay(150);

pub const RESIZE: MotionSpec = MotionSpec::new(200, EASE_OUT);

pub const PANEL_RESIZE: MotionSpec = DIALOG_IN;

pub const TAB_SLIDE: MotionSpec = MotionSpec::new(150, EASE_OUT);

pub const COLLAPSE: MotionSpec = MotionSpec::new(180, EASE_OUT);

pub const NEW_THREAD_TRANSITION: MotionSpec = MotionSpec::new(420, EASE_RESORT);

pub const CHEVRON: MotionSpec = MotionSpec::new(200, EASE);

pub const SCROLL_GLIDE: MotionSpec = MotionSpec::new(500, EASE_IN_OUT);

pub const EASE_TAILWIND: CubicBezier = CubicBezier::new(0.4, 0.0, 0.2, 1.0);

pub const HOVER_FADE: MotionSpec = MotionSpec::new(150, EASE_TAILWIND);

pub const GLYPH_STATE: MotionSpec = MotionSpec::new(280, EASE_OUT_QUINT);

pub const EASE_OUT_SOFT: CubicBezier = CubicBezier::new(0.2, 0.0, 0.0, 1.0);

pub const INDICATOR_SLIDE: MotionSpec = MotionSpec::new(260, EASE_OUT_SOFT);

pub const SPACE_PULSE: MotionSpec = MotionSpec::new(2400, EASE);

pub const GRADIENT_SPIN: MotionSpec = MotionSpec::new(750, EASE);

pub const RESIZE_EDGE_NUDGE: f32 = 5.0;
pub const RESIZE_EDGE_BOUNCE_MS: u64 = 220;
pub const RESIZE_EDGE_BOUNCE_OUT_FRACTION: f32 = 0.32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResizeEdge {
    Min,
    Max,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResizeDragSample {
    pub width: f32,
    pub edge: Option<ResizeEdge>,
    pub starts_bounce: bool,
}

pub fn resize_drag_sample(
    requested: f32,
    min: f32,
    max: f32,
    latched_edge: Option<ResizeEdge>,
    reduced_motion: bool,
) -> ResizeDragSample {
    debug_assert!(min <= max);
    let edge = if requested <= min {
        Some(ResizeEdge::Min)
    } else if requested >= max {
        Some(ResizeEdge::Max)
    } else {
        None
    };
    ResizeDragSample {
        width: requested.clamp(min, max),
        starts_bounce: !reduced_motion && edge.is_some() && edge != latched_edge,
        edge,
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ResizeEdgeBounce {
    pub edge: ResizeEdge,
    pub started: Instant,
}

impl ResizeEdgeBounce {
    pub fn new(edge: ResizeEdge) -> Self {
        Self {
            edge,
            started: Instant::now(),
        }
    }
}

fn smoothstep(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

pub fn resize_bounce_offset(edge: ResizeEdge, raw: f32) -> f32 {
    let raw = raw.clamp(0.0, 1.0);
    let magnitude = if raw < RESIZE_EDGE_BOUNCE_OUT_FRACTION {
        smoothstep(raw / RESIZE_EDGE_BOUNCE_OUT_FRACTION)
    } else {
        1.0 - smoothstep(
            (raw - RESIZE_EDGE_BOUNCE_OUT_FRACTION) / (1.0 - RESIZE_EDGE_BOUNCE_OUT_FRACTION),
        )
    } * RESIZE_EDGE_NUDGE;
    match edge {
        ResizeEdge::Min => -magnitude,
        ResizeEdge::Max => magnitude,
    }
}

pub fn fade_in<E>(id: impl Into<ElementId>, element: E) -> AnimationElement<E>
where
    E: Styled + IntoElement + 'static,
{
    element.with_animation(id, FADE_IN.animation(), |el, t| {
        el.relative().opacity(t).top(px(4.0 * (1.0 - t)))
    })
}

pub fn settle_down<E>(id: impl Into<ElementId>, element: E) -> AnimationElement<E>
where
    E: Styled + IntoElement + 'static,
{
    element.with_animation(id, FADE_IN.animation(), |el, t| {
        el.relative().opacity(t).top(px(-10.0 * (1.0 - t)))
    })
}

pub fn fade_quick<E>(id: impl Into<ElementId>, element: E) -> AnimationElement<E>
where
    E: Styled + IntoElement + 'static,
{
    element.with_animation(id, FADE_QUICK.animation(), |el, t| el.opacity(t))
}

pub fn menu_in<E>(id: impl Into<ElementId>, element: E) -> AnimationElement<E>
where
    E: Styled + IntoElement + 'static,
{
    element.with_animation(id, MENU_IN.animation(), |el, t| {
        el.relative()
            .opacity(0.3 + 0.7 * t)
            .top(px(-2.0 * (1.0 - t)))
    })
}

pub fn menu_in_from<E>(id: impl Into<ElementId>, from: f32, element: E) -> AnimationElement<E>
where
    E: Styled + IntoElement + 'static,
{
    element.with_animation(id, MENU_IN.animation(), move |el, t| {
        el.relative()
            .opacity(0.3 + 0.7 * t)
            .top(px(from * (1.0 - t)))
    })
}

pub fn menu_out_toward<E>(
    id: impl Into<ElementId>,
    toward: f32,
    t: f32,
    element: E,
) -> AnimationElement<E>
where
    E: Styled + IntoElement + 'static,
{
    element.with_animation(id, MENU_OUT.animation(), move |el, _| {
        el.relative().opacity(1.0 - t).top(px(toward * 0.5 * t))
    })
}

pub fn menu_out<E>(id: impl Into<ElementId>, t: f32, element: E) -> AnimationElement<E>
where
    E: Styled + IntoElement + 'static,
{
    element.with_animation(id, MENU_OUT.animation(), move |el, _| {
        el.relative().opacity(1.0 - t).top(px(-2.0 * t))
    })
}

pub fn dialog_in<E>(id: impl Into<ElementId>, element: E) -> AnimationElement<E>
where
    E: Styled + IntoElement + 'static,
{
    element.with_animation(id, DIALOG_IN.animation(), |el, t| {
        el.relative().opacity(t).top(px(2.0 * (1.0 - t)))
    })
}

pub fn splash_out<E>(id: impl Into<ElementId>, element: E) -> AnimationElement<E>
where
    E: Styled + IntoElement + 'static,
{
    element.with_animation(id, SPLASH_OUT.animation(), |el, t| el.opacity(1.0 - t))
}

pub use space_proto::motion::{
    PULSE_MIN_OPACITY, PULSE_MIN_SCALE, PULSE_STAGGER, gspin_opacity, pulse_opacity, pulse_scale,
    pulse_wave, staggered_phase,
};

pub fn matrix_wave(raw_delta: f32, wave_index: usize, wave_count: usize) -> f32 {
    let count = wave_count.max(1) as f32;
    pulse_wave(staggered_phase(raw_delta, wave_index, 1.0 / count))
}

pub fn lerp(from: f32, to: f32, t: f32) -> f32 {
    from + (to - from) * t
}

#[derive(Debug, Clone, Copy)]
struct FadeEntry {
    origin: f32,
    target: f32,
    started: Instant,

    seen: u64,
}

impl FadeEntry {
    fn value(&self, now: Instant, duration: Duration) -> f32 {
        let elapsed = now.saturating_duration_since(self.started);
        if duration.is_zero() || elapsed >= duration {
            return self.target;
        }
        let raw = elapsed.as_secs_f32() / duration.as_secs_f32();
        lerp(self.origin, self.target, HOVER_FADE.curve.eval(raw))
    }

    fn settled(&self, now: Instant, duration: Duration) -> bool {
        self.origin == self.target || now.saturating_duration_since(self.started) >= duration
    }
}

#[derive(Clone, Copy)]
pub(crate) struct DisclosureMotion {
    pub(crate) epoch: u64,
    pub(crate) from: f32,
    pub(crate) to: f32,
    pub(crate) started: std::time::Instant,
}

impl DisclosureMotion {
    pub(crate) fn new(epoch: u64, from: f32, to: f32) -> Self {
        Self {
            epoch,
            from,
            to,
            started: std::time::Instant::now(),
        }
    }

    pub(crate) fn current(self) -> f32 {
        let total = COLLAPSE.total().as_secs_f32();
        let raw = if total > 0.0 {
            self.started.elapsed().as_secs_f32() / total
        } else {
            1.0
        };
        lerp(self.from, self.to, COLLAPSE.progress(raw))
    }

    pub(crate) fn animating(self) -> bool {
        self.started.elapsed() < COLLAPSE.total() + Duration::from_millis(120)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct IndicatorSlide {
    from: f32,
    to: f32,
    started: Instant,
}

impl IndicatorSlide {
    pub fn at(position: f32, now: Instant) -> Self {
        Self {
            from: position,
            to: position,
            started: now,
        }
    }

    fn duration() -> Duration {
        INDICATOR_SLIDE.total().mul_f32(speed_scale())
    }

    fn progress(&self, now: Instant) -> f32 {
        let duration = Self::duration();
        if duration.is_zero() {
            return 1.0;
        }
        let raw =
            now.saturating_duration_since(self.started).as_secs_f32() / duration.as_secs_f32();
        INDICATOR_SLIDE.progress(raw)
    }

    pub fn value_at(&self, now: Instant) -> f32 {
        lerp(self.from, self.to, self.progress(now))
    }

    pub fn retarget(&mut self, to: f32, reduced: bool, now: Instant) {
        let from = if reduced { to } else { self.value_at(now) };
        *self = Self {
            from,
            to,
            started: now,
        };
    }

    pub fn animating_at(&self, now: Instant) -> bool {
        self.from != self.to && now.saturating_duration_since(self.started) < Self::duration()
    }
}

#[derive(Default)]
pub struct HoverFades {
    entries: HashMap<String, FadeEntry>,
    frame: u64,
}

impl HoverFades {
    fn duration() -> Duration {
        HOVER_FADE.total().mul_f32(speed_scale())
    }

    pub fn set_at(&mut self, key: &str, hovered: bool, reduced: bool, now: Instant) {
        let target = if hovered { 1.0 } else { 0.0 };
        let duration = Self::duration();
        let current = self
            .entries
            .get(key)
            .map(|e| e.value(now, duration))
            .unwrap_or(0.0);
        if target == 0.0 && !self.entries.contains_key(key) {
            return;
        }
        let origin = if reduced { target } else { current };
        let seen = self.frame;
        self.entries.insert(
            key.to_string(),
            FadeEntry {
                origin,
                target,
                started: now,
                seen,
            },
        );
    }

    pub fn value_at(&mut self, key: &str, now: Instant) -> f32 {
        let frame = self.frame;
        match self.entries.get_mut(key) {
            Some(entry) => {
                entry.seen = frame;
                entry.value(now, Self::duration())
            }
            None => 0.0,
        }
    }

    pub fn tick_at(&mut self, now: Instant) -> bool {
        self.frame += 1;
        let frame = self.frame;
        let duration = Self::duration();
        let mut active = false;
        self.entries.retain(|_, entry| {
            if entry.seen + 1 < frame {
                return false;
            }
            let settled = entry.settled(now, duration);
            if !settled {
                active = true;
            }

            !(settled && entry.target == 0.0)
        });
        active
    }
}

thread_local! {
    static HOVER_FADES: RefCell<HoverFades> = RefCell::new(HoverFades::default());
}

pub fn hover_t(key: &str) -> f32 {
    HOVER_FADES.with(|fades| fades.borrow_mut().value_at(key, Instant::now()))
}

pub fn set_hover(key: &str, hovered: bool, reduced: bool) {
    HOVER_FADES.with(|fades| {
        fades
            .borrow_mut()
            .set_at(key, hovered, reduced, Instant::now())
    });
}

pub fn hover_listener(
    key: impl Into<SharedString>,
) -> impl Fn(&bool, &mut Window, &mut App) + 'static {
    let key = key.into();
    move |hovered, window, cx| {
        set_hover(&key, *hovered, reduced_motion(cx));

        window.refresh();
    }
}

pub fn hover_fades_active() -> bool {
    HOVER_FADES.with(|fades| fades.borrow_mut().tick_at(Instant::now()))
}

pub fn mix(from: Hsla, to: Hsla, t: f32) -> Hsla {
    let t = t.clamp(0.0, 1.0);
    if t <= 0.0 {
        return from;
    }
    if t >= 1.0 {
        return to;
    }
    let (f, g) = (Rgba::from(from), Rgba::from(to));
    let a = lerp(f.a, g.a, t);
    if a <= f32::EPSILON {
        return Hsla::from(Rgba { a: 0.0, ..g });
    }
    Hsla::from(Rgba {
        r: lerp(f.r * f.a, g.r * g.a, t) / a,
        g: lerp(f.g * f.a, g.g * g.a, t) / a,
        b: lerp(f.b * f.a, g.b * g.a, t) / a,
        a,
    })
}

pub fn hover_blend(key: &str, rest: Hsla, hover: Hsla) -> Hsla {
    mix(rest, hover, hover_t(key))
}

#[derive(Debug, Clone, Copy)]
struct StateEntry {
    origin: f32,
    target: f32,
    started: Instant,
    spec: MotionSpec,
    seen: u64,
}

impl StateEntry {
    fn duration(&self) -> Duration {
        self.spec.total().mul_f32(speed_scale())
    }

    fn value(&self, now: Instant) -> f32 {
        let duration = self.duration();
        let elapsed = now.saturating_duration_since(self.started);
        if duration.is_zero() || elapsed >= duration {
            return self.target;
        }
        let raw = elapsed.as_secs_f32() / duration.as_secs_f32();
        lerp(self.origin, self.target, self.spec.progress(raw))
    }

    fn settled(&self, now: Instant) -> bool {
        self.origin == self.target || now.saturating_duration_since(self.started) >= self.duration()
    }
}

#[derive(Default)]
pub struct StateMorphs {
    entries: HashMap<String, StateEntry>,
    frame: u64,
}

impl StateMorphs {
    pub fn value_at(
        &mut self,
        key: &str,
        on: bool,
        spec: MotionSpec,
        reduced: bool,
        now: Instant,
    ) -> f32 {
        let target = if on { 1.0 } else { 0.0 };
        let frame = self.frame;
        let Some(entry) = self.entries.get_mut(key) else {
            self.entries.insert(
                key.to_string(),
                StateEntry {
                    origin: target,
                    target,
                    started: now,
                    spec,
                    seen: frame,
                },
            );
            return target;
        };
        if entry.target != target {
            let current = entry.value(now);
            *entry = StateEntry {
                origin: if reduced { target } else { current },
                target,
                started: now,
                spec,
                seen: frame,
            };
        }
        entry.seen = frame;
        entry.value(now)
    }

    pub fn tick_at(&mut self, now: Instant) -> bool {
        self.frame += 1;
        let frame = self.frame;
        let mut active = false;
        self.entries.retain(|_, entry| {
            if entry.seen + 1 < frame {
                return false;
            }
            active |= !entry.settled(now);
            true
        });
        active
    }
}

thread_local! {
    static STATE_MORPHS: RefCell<StateMorphs> = RefCell::new(StateMorphs::default());
}

pub fn state_t(key: &str, on: bool, spec: MotionSpec, reduced: bool) -> f32 {
    STATE_MORPHS.with(|morphs| {
        morphs
            .borrow_mut()
            .value_at(key, on, spec, reduced, Instant::now())
    })
}

pub fn state_morphs_active() -> bool {
    STATE_MORPHS.with(|morphs| morphs.borrow_mut().tick_at(Instant::now()))
}

pub fn speed_scale() -> f32 {
    static SCALE: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *SCALE.get_or_init(|| {
        std::env::var("SPACE_MOTION_SCALE")
            .ok()
            .and_then(|v| v.parse::<f32>().ok())
            .filter(|s| s.is_finite())
            .map(|s| s.clamp(0.01, 100.0))
            .unwrap_or(1.0)
    })
}

pub fn set_reduced_motion(cx: &mut App, reduced: bool) {
    cx.set_reduce_motion(reduced);
}

pub fn reduced_motion(cx: &App) -> bool {
    cx.reduce_motion()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ReduceMotion {
    #[default]
    System,
    On,
    Off,
}

impl ReduceMotion {
    pub const ALL: [Self; 3] = [Self::System, Self::On, Self::Off];

    pub const fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::On => "On",
            Self::Off => "Off",
        }
    }
}

struct MotionState {
    preference: ReduceMotion,
    pause_in_background: bool,
    system: bool,
    active: bool,
}

impl Global for MotionState {}

fn state_mut(cx: &mut App) -> Option<&mut MotionState> {
    cx.has_global::<MotionState>()
        .then(|| cx.global_mut::<MotionState>())
}

pub fn resolve(
    preference: ReduceMotion,
    system: bool,
    pause_in_background: bool,
    active: bool,
) -> bool {
    let reduced = match preference {
        ReduceMotion::System => system,
        ReduceMotion::On => true,
        ReduceMotion::Off => false,
    };
    reduced || (pause_in_background && !active)
}

pub fn init(preference: ReduceMotion, pause_in_background: bool, cx: &mut App) {
    cx.set_global(MotionState {
        preference,
        pause_in_background,
        system: false,
        active: true,
    });
    refresh_system(cx);
    apply(cx);
}

pub fn preference(cx: &App) -> ReduceMotion {
    cx.try_global::<MotionState>()
        .map(|state| state.preference)
        .unwrap_or_default()
}

pub fn pause_in_background(cx: &App) -> bool {
    cx.try_global::<MotionState>()
        .is_some_and(|state| state.pause_in_background)
}

pub fn system_reduces_motion(cx: &App) -> bool {
    cx.try_global::<MotionState>()
        .is_some_and(|state| state.system)
}

pub fn set_preference(preference: ReduceMotion, cx: &mut App) {
    let Some(state) = state_mut(cx) else {
        return;
    };
    if state.preference == preference {
        return;
    }
    state.preference = preference;
    apply(cx);
    crate::settings::update(crate::settings::SavePolicy::Immediate, cx, |settings| {
        settings.reduce_motion = preference;
    });
}

pub fn set_pause_in_background(enabled: bool, cx: &mut App) {
    let Some(state) = state_mut(cx) else {
        return;
    };
    if state.pause_in_background == enabled {
        return;
    }
    state.pause_in_background = enabled;
    apply(cx);
    crate::settings::update(crate::settings::SavePolicy::Immediate, cx, |settings| {
        settings.pause_animations_in_background = enabled;
    });
}

pub fn window_activation_changed(active: bool, cx: &mut App) {
    if !cx.has_global::<MotionState>() {
        return;
    }
    if active {
        refresh_system(cx);
    }
    set_window_active(active, cx);
}

fn set_window_active(active: bool, cx: &mut App) {
    let Some(state) = state_mut(cx) else {
        return;
    };
    state.active = active;
    apply(cx);
}

fn set_system(system: bool, cx: &mut App) {
    let Some(state) = state_mut(cx) else {
        return;
    };
    state.system = system;
    apply(cx);
}

fn apply(cx: &mut App) {
    let Some(state) = cx.try_global::<MotionState>() else {
        return;
    };
    let reduced = resolve(
        state.preference,
        state.system,
        state.pause_in_background,
        state.active,
    );

    set_reduced_motion(cx, reduced);
}

#[cfg(target_os = "macos")]
fn refresh_system(cx: &mut App) {
    use objc::runtime::{NO, Object};
    use objc::{class, msg_send, sel, sel_impl};
    let reduce = unsafe {
        let workspace: *mut Object = msg_send![class!(NSWorkspace), sharedWorkspace];
        let reduce: objc::runtime::BOOL =
            msg_send![workspace, accessibilityDisplayShouldReduceMotion];
        reduce != NO
    };
    set_system(reduce, cx);
}

#[cfg(windows)]
fn refresh_system(cx: &mut App) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW,
    };
    let mut enabled: windows_sys::core::BOOL = 1;
    let read = unsafe {
        SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut enabled).cast(), 0)
    };
    set_system(read != 0 && enabled == 0, cx);
}

#[cfg(target_os = "linux")]
fn refresh_system(cx: &mut App) {
    use ashpd::desktop::settings::{ReducedMotion, Settings};
    use gpui::AppContext as _;
    let read = cx.background_spawn(async {
        let settings = Settings::new().await.ok()?;
        let motion = settings.reduced_motion().await.ok()?;
        Some(motion == ReducedMotion::ReducedMotion)
    });
    cx.spawn(async move |cx| {
        let reduce = read.await.unwrap_or(false);
        cx.update(|cx| set_system(reduce, cx));
    })
    .detach();
}

#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
fn refresh_system(_cx: &mut App) {}

#[cfg(test)]
mod tests {

    #[test]
    fn indicator_slide_is_interruptible_and_snaps_when_reduced() {
        let t0 = Instant::now();
        let mut slide = IndicatorSlide::at(0.0, t0);
        assert!(!slide.animating_at(t0));
        slide.retarget(2.0, false, t0);
        assert_eq!(slide.value_at(t0), 0.0);
        assert!(slide.animating_at(t0 + Duration::from_millis(50)));
        let mid = t0 + Duration::from_millis(80);
        let drawn = slide.value_at(mid);
        assert!(drawn > 0.0 && drawn < 2.0);

        slide.retarget(0.0, false, mid);
        assert_eq!(slide.value_at(mid), drawn);
        let end = mid + INDICATOR_SLIDE.total();
        assert_eq!(slide.value_at(end), 0.0);
        assert!(!slide.animating_at(end));
        slide.retarget(1.0, true, end);
        assert_eq!(slide.value_at(end), 1.0);
        assert!(!slide.animating_at(end));
    }
    #[test]
    fn reduced_activity_pulse_is_slow_uniform_and_gentle() {
        for phase in [0.0, 0.1, 0.25, 0.5, 0.75, 0.9] {
            let pulse = ActivityPulse {
                phase,
                subtle: true,
            };
            let opacity = pulse.opacity(0.0, 0.1);
            assert!((0.6..=0.8).contains(&opacity));
            assert_eq!(opacity, pulse.opacity(0.5, 0.1), "no travelling wave");
        }
        let rest = ActivityPulse {
            phase: 0.0,
            subtle: true,
        }
        .opacity(0.0, 0.1);
        let crest = ActivityPulse {
            phase: 0.5,
            subtle: true,
        }
        .opacity(0.0, 0.1);
        assert!(
            crest > rest,
            "the activity cue must visibly change brightness"
        );
    }

    #[gpui::test]
    fn activity_pulse_honors_explicit_on_and_background_pause(cx: &mut gpui::TestAppContext) {
        use gpui::AppContext as _;

        cx.update(|cx| {
            for (preference, system, pause_in_background, active, animates) in [
                (ReduceMotion::On, false, false, true, false),
                (ReduceMotion::On, true, false, true, false),
                (ReduceMotion::System, true, true, false, false),
                (ReduceMotion::Off, true, true, false, false),
                (ReduceMotion::System, true, true, true, true),
                (ReduceMotion::System, true, false, false, true),
                (ReduceMotion::System, false, false, true, true),
                (ReduceMotion::Off, true, false, true, true),
            ] {
                cx.set_global(MotionState {
                    preference,
                    pause_in_background,
                    system,
                    active,
                });
                apply(cx);
                let view = cx.new(|_| ());
                let pulse = activity_pulse(view.entity_id(), cx);
                let leased = cx
                    .try_global::<PulseClock>()
                    .is_some_and(|clock| clock.leases.contains_key(&view.entity_id()));
                assert_eq!(
                    leased, animates,
                    "{preference:?}, system={system}, pause={pause_in_background}, active={active}"
                );
                if reduced_motion(cx) {
                    assert!(pulse.subtle);
                    let decorative_view = cx.new(|_| ());
                    assert_eq!(
                        pulse_delta(&SPACE_PULSE, decorative_view.entity_id(), cx),
                        0.0
                    );
                    assert!(!cx.try_global::<PulseClock>().is_some_and(|clock| {
                        clock.leases.contains_key(&decorative_view.entity_id())
                    }));
                }
            }
        });
    }

    #[gpui::test]
    fn cached_activity_loaders_keep_renewing_under_system_reduced_motion(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::{AppContext as _, Context, ParentElement as _, Render};

        struct Loaders;
        impl Render for Loaders {
            fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let theme = crate::theme::Theme::dark();
                gpui::div()
                    .child(crate::loaders::gradient_spinner(
                        "working",
                        &theme,
                        2.5,
                        cx.entity_id(),
                        cx,
                    ))
                    .child(crate::loaders::mini_glyph_spinner(
                        "sidebar-working",
                        2.0,
                        theme.glyph,
                        cx.entity_id(),
                        cx,
                    ))
            }
        }

        cx.update(|cx| {
            cx.set_global(MotionState {
                preference: ReduceMotion::System,
                pause_in_background: false,
                system: true,
                active: true,
            });
            apply(cx);
        });
        let window = cx.add_window(|_, _| Loaders);
        cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear())
            .unwrap();
        cx.run_until_parked();
        for _ in 0..20 {
            cx.background_executor.advance_clock(PULSE_TICK);
            cx.run_until_parked();
            cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear())
                .unwrap();
        }
        cx.update(|cx| {
            let clock = cx.global::<PulseClock>();
            assert!(clock.tick >= 20);
            assert_eq!(
                clock.leases.len(),
                2,
                "transcript and cached sidebar loader"
            );
            assert!(
                clock.leases.values().all(|lease| lease.stride == 2),
                "both loaders renew at 15Hz"
            );
        });
    }

    #[gpui::test]
    fn system_reduced_motion_keeps_activity_loaders_ticking(cx: &mut gpui::TestAppContext) {
        use gpui::AppContext as _;

        cx.update(|cx| {
            cx.set_global(MotionState {
                preference: ReduceMotion::System,
                pause_in_background: false,
                system: true,
                active: true,
            });
            apply(cx);
            assert!(reduced_motion(cx));

            let view = cx.new(|_| ());
            drop(crate::loaders::gradient_spinner(
                "working",
                &crate::theme::Theme::dark(),
                2.5,
                view.entity_id(),
                cx,
            ));
            assert!(
                cx.try_global::<PulseClock>()
                    .is_some_and(|clock| clock.leases.contains_key(&view.entity_id())),
                "a working indicator must keep receiving ticks with system reduced motion"
            );
        });
    }

    #[test]
    fn pulse_stride_reestablishes_after_each_paint() {
        let now = Instant::now();
        let mut lease = PulseLease {
            until: now + PULSE_LEASE,
            stride: 2,
        };
        assert!(!lease.take_tick(1), "slow loader skips odd ticks");
        assert!(lease.take_tick(2));
        lease.renew(now, 2);
        lease.renew(now, 1);
        assert!(lease.take_tick(3), "fast animation wins while mounted");
        lease.renew(now, 2);
        assert!(lease.take_tick(4));
        lease.renew(now, 2);
        assert!(
            !lease.take_tick(5),
            "retired fast animation leaves no sticky stride"
        );
        assert!(lease.take_tick(6));
        assert!(!lease.take_tick(7), "unpainted view cannot renew itself");
        assert!(lease.until <= now + PULSE_LEASE);
    }

    #[test]
    fn eval_never_escapes_unit_interval_dense_sweep() {
        for curve in [EASE_OUT_EXPO, EASE_OUT, EASE, EASE_RESORT, EASE_IN_OUT] {
            for i in 0..=100_000u32 {
                let x = i as f32 / 100_000.0;
                let y = curve.eval(x);
                assert!((0.0..=1.0).contains(&y), "eval({x}) = {y} escaped [0,1]");
            }
            for x in [0.999_999f32, 0.999_999_9, 1.0 - f32::EPSILON] {
                let y = curve.eval(x);
                assert!((0.0..=1.0).contains(&y), "eval({x}) = {y} escaped [0,1]");
            }
        }
    }

    use super::*;

    fn assert_close(actual: f32, expected: f32, tol: f32, ctx: &str) {
        assert!(
            (actual - expected).abs() <= tol,
            "{ctx}: got {actual}, expected {expected} ±{tol}"
        );
    }

    #[test]
    fn bezier_linear_is_identity() {
        let linear = CubicBezier::new(0.0, 0.0, 1.0, 1.0);
        for x in [0.0, 0.1, 0.25, 0.5, 0.75, 0.9, 1.0] {
            assert_close(linear.eval(x), x, 1e-4, "linear");
        }
    }

    #[test]
    fn bezier_known_values() {
        let cases: [(&str, CubicBezier, [f32; 5]); 3] = [
            (
                "expo",
                EASE_OUT_EXPO,
                [0.494391, 0.825622, 0.971779, 0.997677, 0.999878],
            ),
            (
                "ease-out",
                EASE_OUT,
                [0.160572, 0.378138, 0.684643, 0.906535, 0.982973],
            ),
            (
                "ease",
                EASE,
                [0.094796, 0.408511, 0.802403, 0.960459, 0.994316],
            ),
        ];
        for (name, curve, expected) in cases {
            for (x, want) in [0.1, 0.25, 0.5, 0.75, 0.9].into_iter().zip(expected) {
                assert_close(curve.eval(x), want, 1e-3, name);
            }
        }
    }

    #[test]
    fn bezier_endpoints_and_clamping() {
        for curve in [EASE_OUT_EXPO, EASE_OUT, EASE, EASE_RESORT, EASE_IN_OUT] {
            assert_eq!(curve.eval(0.0), 0.0);
            assert_eq!(curve.eval(1.0), 1.0);
            assert_eq!(curve.eval(-0.5), 0.0);
            assert_eq!(curve.eval(1.5), 1.0);
        }
    }

    #[test]
    fn bezier_is_monotonic_for_catalog_curves() {
        for curve in [EASE_OUT_EXPO, EASE_OUT, EASE, EASE_RESORT, EASE_IN_OUT] {
            let mut last = 0.0;
            for i in 0..=100 {
                let y = curve.eval(i as f32 / 100.0);
                assert!(y >= last - 1e-4, "monotonicity violated at {i}");
                last = y;
            }
        }
    }

    #[test]
    fn spec_delay_holds_then_runs() {
        assert_eq!(SPLASH_OUT.total(), Duration::from_millis(650));
        assert_eq!(SPLASH_OUT.progress(0.0), 0.0);

        assert_eq!(SPLASH_OUT.progress(0.2), 0.0);

        assert_eq!(SPLASH_OUT.progress(1.0), 1.0);
        assert_eq!(SPLASH_OUT.progress(2.0), 1.0);

        let mid = SPLASH_OUT.progress(0.65);
        assert!(mid > 0.0 && mid < 1.0);

        assert_close(
            FADE_IN.progress(0.5),
            EASE_OUT_EXPO.eval(0.5),
            1e-6,
            "no-delay",
        );
    }

    #[test]
    fn catalog_timings_match_space() {
        assert_eq!(FADE_IN.duration_ms, 500);
        assert_eq!(FADE_QUICK.duration_ms, 150);
        assert_eq!(MENU_IN.duration_ms, 140);
        assert_eq!(DIALOG_IN.duration_ms, 180);
        assert_eq!((SPLASH_OUT.duration_ms, SPLASH_OUT.delay_ms), (500, 150));
        assert_eq!(RESIZE.duration_ms, 200);
        assert_eq!(TAB_SLIDE.duration_ms, 150);
        assert_eq!(COLLAPSE.duration_ms, 180);
        assert_eq!(NEW_THREAD_TRANSITION.duration_ms, 420);
        assert_eq!(NEW_THREAD_TRANSITION.curve, EASE_RESORT);
        assert_eq!(CHEVRON.duration_ms, 200);
        assert_eq!(SPACE_PULSE.duration_ms, 2400);
        assert_eq!(GRADIENT_SPIN.duration_ms, 750);
        assert_eq!(EASE_OUT_EXPO, CubicBezier::new(0.16, 1.0, 0.3, 1.0));
        assert_eq!(EASE_OUT_QUINT, CubicBezier::new(0.22, 1.0, 0.36, 1.0));
    }

    #[test]
    fn pulse_wave_endpoints() {
        assert_close(pulse_wave(0.0), 0.0, 1e-6, "wave start");
        assert_close(pulse_wave(0.5), 1.0, 1e-6, "wave peak");
        assert_close(pulse_wave(1.0), 0.0, 1e-6, "wave end");
        assert_close(pulse_opacity(0.0), 0.08, 1e-6, "opacity floor");
        assert_close(pulse_opacity(0.5), 1.0, 1e-6, "opacity peak");
        assert_close(pulse_scale(0.0), 0.9, 1e-6, "scale floor");
        assert_close(pulse_scale(0.5), 1.0, 1e-6, "scale peak");
    }

    #[test]
    fn stagger_wraps_and_orders_cells() {
        assert_close(staggered_phase(0.0, 0, PULSE_STAGGER), 0.0, 1e-6, "cell 0");
        assert_close(
            staggered_phase(0.0, 1, PULSE_STAGGER),
            1.0 - PULSE_STAGGER,
            1e-5,
            "cell 1 wraps",
        );

        assert_close(
            staggered_phase(0.3, 2, PULSE_STAGGER),
            staggered_phase(0.3 + 1.0, 2, PULSE_STAGGER),
            2e-6,
            "periodic",
        );

        let peak0 = matrix_wave(0.5, 0, 5);
        assert_close(peak0, 1.0, 1e-5, "diag 0 peak at half period");
    }

    #[test]
    fn lerp_basics() {
        assert_eq!(lerp(208.0, 400.0, 0.0), 208.0);
        assert_eq!(lerp(208.0, 400.0, 1.0), 400.0);
        assert_eq!(lerp(0.0, 10.0, 0.5), 5.0);
    }

    #[test]
    fn hover_fade_ramps_and_reverses_continuously() {
        let mut fades = HoverFades::default();
        let t0 = Instant::now();
        let ms = |m: u64| t0 + Duration::from_millis(m);

        fades.set_at("pill", true, false, t0);
        assert_eq!(fades.value_at("pill", t0), 0.0);
        let mid = fades.value_at("pill", ms(75));
        assert!(mid > 0.0 && mid < 1.0, "mid-flight enter: {mid}");
        assert_eq!(fades.value_at("pill", ms(150)), 1.0);
        assert_eq!(fades.value_at("pill", ms(400)), 1.0, "clamps past the end");

        fades.set_at("pill", true, false, t0);
        let at_flip = fades.value_at("pill", ms(75));
        fades.set_at("pill", false, false, ms(75));
        let after_flip = fades.value_at("pill", ms(75));
        assert!(
            (after_flip - at_flip).abs() < 1e-4,
            "continuity: {at_flip} vs {after_flip}"
        );
        let falling = fades.value_at("pill", ms(140));
        assert!(falling < after_flip, "fades back down");
        assert_eq!(fades.value_at("pill", ms(225)), 0.0, "lands at rest");
    }

    #[test]
    fn state_morph_snaps_on_mount_and_reverses_continuously() {
        let mut morphs = StateMorphs::default();
        let t0 = Instant::now();
        let ms = |m: u64| t0 + Duration::from_millis(m);
        let morph = |m: &mut StateMorphs, on, at| m.value_at("glyph", on, GLYPH_STATE, false, at);

        assert_eq!(morph(&mut morphs, true, t0), 1.0);
        assert!(!morphs.tick_at(t0));

        assert_eq!(morph(&mut morphs, false, ms(10)), 1.0);
        let mid = morph(&mut morphs, false, ms(80));
        assert!(mid > 0.0 && mid < 1.0, "mid-flight: {mid}");
        assert!(morphs.tick_at(ms(80)));

        let at_flip = morph(&mut morphs, true, ms(80));
        assert!(
            (at_flip - mid).abs() < 1e-4,
            "continuity: {mid} vs {at_flip}"
        );
        assert_eq!(morph(&mut morphs, true, ms(400)), 1.0);
        assert!(!morphs.tick_at(ms(400)));

        assert_eq!(
            morphs.value_at("glyph", false, GLYPH_STATE, true, ms(500)),
            0.0
        );

        morphs.tick_at(ms(600));
        morphs.tick_at(ms(700));
        assert!(morphs.entries.is_empty());
    }

    #[test]
    fn hover_fade_reduced_motion_snaps() {
        let mut fades = HoverFades::default();
        let t0 = Instant::now();
        fades.set_at("row", true, true, t0);
        assert_eq!(fades.value_at("row", t0), 1.0, "enter snaps to 1");
        fades.set_at("row", false, true, t0);
        assert_eq!(fades.value_at("row", t0), 0.0, "leave snaps to 0");
    }

    #[test]
    fn hover_fade_leave_without_enter_is_inert() {
        let mut fades = HoverFades::default();
        let t0 = Instant::now();
        fades.set_at("ghost", false, false, t0);
        assert!(fades.entries.is_empty(), "no entry for a leave-only key");
        assert_eq!(fades.value_at("ghost", t0), 0.0);
    }

    #[test]
    fn hover_tick_reports_flight_and_prunes() {
        let mut fades = HoverFades::default();
        let t0 = Instant::now();
        let ms = |m: u64| t0 + Duration::from_millis(m);

        fades.set_at("a", true, false, t0);

        assert!(fades.tick_at(ms(50)));
        fades.value_at("a", ms(50));
        assert!(fades.tick_at(ms(100)));
        fades.value_at("a", ms(100));

        assert!(!fades.tick_at(ms(200)));
        fades.value_at("a", ms(200));
        assert_eq!(fades.value_at("a", ms(250)), 1.0);

        fades.set_at("a", false, false, ms(250));
        assert!(fades.tick_at(ms(300)));
        fades.value_at("a", ms(300));
        assert!(!fades.tick_at(ms(500)), "settled at rest");
        assert!(fades.entries.is_empty(), "rest entries are pruned");
    }

    #[test]
    fn hover_tick_evicts_unread_entries() {
        let mut fades = HoverFades::default();
        let t0 = Instant::now();
        let ms = |m: u64| t0 + Duration::from_millis(m);
        fades.set_at("menu-row", true, false, t0);
        fades.tick_at(ms(16));
        fades.value_at("menu-row", ms(16));
        fades.tick_at(ms(32));
        fades.tick_at(ms(48));
        assert!(fades.entries.is_empty(), "unread entry evicted");
        assert_eq!(fades.value_at("menu-row", ms(64)), 0.0);
    }

    #[test]
    fn mix_endpoints_and_transparent_blend() {
        let rest = crate::theme::neutral(0.235);
        let hover = crate::theme::neutral(0.29);
        assert_eq!(mix(rest, hover, 0.0), rest);
        assert_eq!(mix(rest, hover, 1.0), hover);
        assert_eq!(mix(rest, hover, -1.0), rest, "t clamps low");
        assert_eq!(mix(rest, hover, 2.0), hover, "t clamps high");

        let mid = mix(rest, hover, 0.5);
        assert!(mid.l > rest.l && mid.l < hover.l, "mid lightness {}", mid.l);

        let _guard = crate::theme::lock_appearance();
        let wash = crate::theme::ink(0.06);
        let half = mix(gpui::transparent_black(), wash, 0.5);
        assert!((half.a - 0.03).abs() < 1e-4, "alpha midpoint {}", half.a);
        let half_rgba = Rgba::from(half);
        assert!(
            half_rgba.r > 0.99 && half_rgba.g > 0.99 && half_rgba.b > 0.99,
            "white wash keeps its hue: {half_rgba:?}"
        );
    }

    #[test]
    fn hover_spec_matches_tailwind_transition_colors() {
        assert_eq!(HOVER_FADE.duration_ms, 150);
        assert_eq!(HOVER_FADE.delay_ms, 0);
        assert_eq!(EASE_TAILWIND, CubicBezier::new(0.4, 0.0, 0.2, 1.0));
    }

    #[test]
    fn gspin_pulse_shape() {
        assert_close(gspin_opacity(0.0, 0.1), 1.0, 1e-6, "cycle start");
        assert_close(gspin_opacity(0.45, 0.1), 0.1, 1e-6, "fully dim");
        assert_close(gspin_opacity(0.9, 0.1), 0.1, 1e-6, "rest band");
        assert_close(gspin_opacity(1.0, 0.1), 1.0, 1e-6, "wraps to full");
        let mid_fall = gspin_opacity(0.2, 0.1);
        assert!(mid_fall > 0.1 && mid_fall < 1.0, "eases down");
        let mid_rise = gspin_opacity(0.96, 0.1);
        assert!(mid_rise > 0.1 && mid_rise < 1.0, "eases up");
    }

    #[test]
    fn reduce_motion_follows_system_unless_pinned() {
        use ReduceMotion::*;
        assert!(resolve(System, true, false, true));
        assert!(!resolve(System, false, false, true));
        assert!(resolve(On, false, false, true));
        assert!(!resolve(Off, true, false, true), "Off overrides the system");
    }

    #[test]
    fn background_pause_only_applies_when_enabled_and_unfocused() {
        use ReduceMotion::*;
        assert!(resolve(Off, false, true, false));
        assert!(!resolve(Off, false, true, true), "focused window animates");
        assert!(!resolve(Off, false, false, false), "opt-in only");
        assert!(resolve(On, false, false, false));
    }

    #[gpui::test]
    fn focus_and_preference_drive_the_global_flag(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            cx.set_global(MotionState {
                preference: ReduceMotion::Off,
                pause_in_background: false,
                system: true,
                active: true,
            });
            apply(cx);
            assert!(!reduced_motion(cx), "Off ignores the system");

            set_window_active(false, cx);
            assert!(!reduced_motion(cx), "pause is opt-in");
            set_pause_in_background(true, cx);
            assert!(reduced_motion(cx), "unfocused window pauses");
            set_window_active(true, cx);
            assert!(!reduced_motion(cx), "refocus resumes");

            set_preference(ReduceMotion::System, cx);
            assert!(reduced_motion(cx), "System follows the recorded OS value");
            set_system(false, cx);
            assert!(!reduced_motion(cx));
        });
    }
}

#[cfg(windows)]
#[path = "motion/windows_pulse.rs"]
mod windows_pulse;

pub fn fast_tier(
    id: impl Into<ElementId>,
    element: impl IntoElement + gpui::Styled + 'static,
) -> impl IntoElement {
    element.with_animation(id, Animation::new(Duration::from_millis(700)), |el, t| {
        el.opacity(1.0 - 0.35 * (1.0 - t) * (std::f32::consts::PI * t).sin())
    })
}
