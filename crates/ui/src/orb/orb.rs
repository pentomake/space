use std::{cell::RefCell, rc::Rc, time::Duration};

use gpui::{
    Bounds, Context, IntoElement, ParentElement, Pixels, Render, Styled, Task, Window, canvas, div,
    px,
};
use space_orb::{
    OrbAnimator, OrbSize, OrbState, OrbTheme,
    engine::{Frame, draw_mode_into},
    resolve_preset,
};
use std::time::Instant;

use crate::orb::paint::paint_frame;

pub const DEFAULT_TARGET_FPS: f32 = 30.0;

pub struct Orb {
    animator: OrbAnimator,

    scale: f32,
    theme: OrbTheme,
    paused: bool,

    reduced_motion: bool,

    target_fps: f32,

    pause_when_inactive: bool,

    visible: bool,

    frame: Rc<RefCell<Frame>>,

    geometry_dirty: bool,

    tick: Option<Task<()>>,

    activation: Option<gpui::Subscription>,
}

impl Default for Orb {
    fn default() -> Self {
        Self::new()
    }
}

impl Orb {
    pub fn new() -> Self {
        Self {
            animator: OrbAnimator::new(OrbState::Working, OrbSize::Avatar),
            scale: 1.0,
            theme: OrbTheme::Auto,
            paused: false,
            reduced_motion: false,
            target_fps: DEFAULT_TARGET_FPS,
            pause_when_inactive: true,
            visible: true,
            frame: Rc::new(RefCell::new(Frame::new())),
            geometry_dirty: true,
            tick: None,
            activation: None,
        }
    }

    pub fn state(mut self, state: OrbState) -> Self {
        self.animator.set_state(state, &Frame::new());
        self
    }

    pub fn size(mut self, size: OrbSize) -> Self {
        self.animator.set_size(size);
        self
    }

    pub fn scale(mut self, scale: f32) -> Self {
        self.scale = sanitize_scale(scale);
        self
    }

    pub fn theme(mut self, theme: OrbTheme) -> Self {
        self.theme = theme;
        self
    }

    pub fn speed(mut self, speed: f32) -> Self {
        self.animator.set_speed(speed);
        self
    }

    pub fn paused(mut self, paused: bool) -> Self {
        self.paused = paused;
        self
    }

    pub fn state_transition(mut self, duration: Duration) -> Self {
        self.animator.set_transition(duration);
        self
    }

    pub fn reduced_motion(mut self, reduced: bool) -> Self {
        self.reduced_motion = reduced;
        self
    }

    pub fn target_fps(mut self, fps: f32) -> Self {
        self.target_fps = sanitize_fps(fps);
        self
    }

    pub fn pause_when_inactive(mut self, pause: bool) -> Self {
        self.pause_when_inactive = pause;
        self
    }

    pub fn visible(mut self, visible: bool) -> Self {
        self.visible = visible;
        self
    }

    pub fn set_state(&mut self, state: OrbState, cx: &mut Context<Self>) {
        if self.animator.set_state(state, &self.frame.borrow()) {
            self.geometry_dirty = true;
            cx.notify();
        }
    }

    pub fn set_size(&mut self, size: OrbSize, cx: &mut Context<Self>) {
        if self.animator.set_size(size) {
            self.geometry_dirty = true;
            cx.notify();
        }
    }

    pub fn set_scale(&mut self, scale: f32, cx: &mut Context<Self>) {
        let scale = sanitize_scale(scale);
        if (self.scale - scale).abs() > f32::EPSILON {
            self.scale = scale;
            cx.notify();
        }
    }

    pub fn set_theme(&mut self, theme: OrbTheme, cx: &mut Context<Self>) {
        if self.theme != theme {
            self.theme = theme;
            cx.notify();
        }
    }

    pub fn set_speed(&mut self, speed: f32, cx: &mut Context<Self>) {
        if self.animator.set_speed(speed) {
            self.geometry_dirty = true;
            cx.notify();
        }
    }

    pub fn set_audio_levels(&mut self, microphone: f32, speaker: f32, cx: &mut Context<Self>) {
        if self
            .animator
            .set_audio_levels(microphone, speaker, Instant::now())
        {
            self.geometry_dirty = true;
            cx.notify();
        }
    }

    pub fn set_paused(&mut self, paused: bool, cx: &mut Context<Self>) {
        if self.paused == paused {
            return;
        }
        self.paused = paused;
        if paused {
            self.animator.stop(Instant::now());
        }
        self.geometry_dirty = true;
        cx.notify();
    }

    pub fn set_reduced_motion(&mut self, reduced: bool, cx: &mut Context<Self>) {
        if self.reduced_motion != reduced {
            self.reduced_motion = reduced;
            if reduced {
                self.animator.stop(Instant::now());
                self.animator.cancel_transition();
            }
            self.geometry_dirty = true;
            cx.notify();
        }
    }

    pub fn set_target_fps(&mut self, fps: f32, cx: &mut Context<Self>) {
        self.target_fps = sanitize_fps(fps);
        cx.notify();
    }

    pub fn set_pause_when_inactive(&mut self, pause: bool, cx: &mut Context<Self>) {
        if self.pause_when_inactive != pause {
            self.pause_when_inactive = pause;
            cx.notify();
        }
    }

    pub fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.visible != visible {
            self.visible = visible;
            if !visible {
                self.animator.stop(Instant::now());
                self.animator.cancel_transition();
            }
            self.geometry_dirty = true;
            cx.notify();
        }
    }

    pub fn state_value(&self) -> OrbState {
        self.animator.state()
    }

    pub fn size_value(&self) -> OrbSize {
        self.animator.size()
    }

    pub fn theme_value(&self) -> OrbTheme {
        self.theme
    }

    pub fn speed_value(&self) -> f32 {
        self.animator.speed()
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }

    pub fn reduced_motion_value(&self) -> bool {
        self.reduced_motion
    }

    pub fn target_fps_value(&self) -> f32 {
        self.target_fps
    }

    pub fn pause_when_inactive_value(&self) -> bool {
        self.pause_when_inactive
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    fn dark(&self, cx: &gpui::App) -> bool {
        match self.theme {
            OrbTheme::Dark => true,
            OrbTheme::Light => false,
            OrbTheme::Auto => crate::theme::Theme::of(cx).appearance.is_dark(),
        }
    }

    fn schedule_tick(&mut self, cx: &mut Context<Self>) {
        if self.tick.is_some() {
            return;
        }
        let period = Duration::from_secs_f32(1.0 / self.target_fps);
        self.tick = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(period).await;
            let _ = this.update(cx, |orb, cx| {
                orb.tick = None;
                orb.geometry_dirty = true;
                cx.notify();
            });
        }));
    }
}

impl Render for Orb {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.activation.is_none() {
            self.activation = Some(cx.observe_window_activation(window, |orb, window, cx| {
                if orb.pause_when_inactive && !window.is_window_active() {
                    orb.animator.stop(Instant::now());
                }
                orb.geometry_dirty = true;
                cx.notify();
            }));
        }

        let size_px = self.animator.pixels();
        let scale = self.scale;
        let dark = self.dark(cx);
        let reduced = self.reduced_motion || cx.reduce_motion();
        let animating = self.visible
            && !self.paused
            && !reduced
            && (!self.pause_when_inactive || window.is_window_active());
        self.animator.tick(Instant::now(), animating, reduced);
        let r_min = self.animator.r_min();

        if self.geometry_dirty {
            self.animator.draw(&mut self.frame.borrow_mut());
            self.geometry_dirty = false;
        }

        if animating {
            self.schedule_tick(cx);
        } else {
            self.tick = None;
        }

        let frame = self.frame.clone();
        div()
            .size(px(size_px * scale))
            .flex_shrink_0()
            .overflow_hidden()
            .child(
                canvas(
                    move |_bounds: Bounds<Pixels>, _window, _cx| (),
                    move |bounds, (), window, _cx| {
                        paint_frame(window, bounds, &frame.borrow(), dark, r_min, scale);
                    },
                )
                .size_full(),
            )
    }
}

pub fn orb_element(
    state: OrbState,
    size: OrbSize,
    t: f32,
    frame: &Rc<RefCell<Frame>>,
) -> impl IntoElement {
    let resolved = resolve_preset(state, size);
    let size_px = size.pixels();
    let frame = frame.clone();
    draw_mode_into(
        resolved.mode,
        size_px,
        t,
        &resolved.opts,
        &mut frame.borrow_mut(),
    );
    let r_min = resolved.opts.r_min.unwrap_or(0.3);
    div()
        .size(px(size_px))
        .flex_shrink_0()
        .overflow_hidden()
        .child(
            canvas(
                move |_bounds: Bounds<Pixels>, _window, _cx| (),
                move |bounds, (), window, cx| {
                    let dark = crate::theme::Theme::of(cx).appearance.is_dark();
                    paint_frame(window, bounds, &frame.borrow(), dark, r_min, 1.0);
                },
            )
            .size_full(),
        )
}

fn sanitize_scale(scale: f32) -> f32 {
    if scale.is_finite() {
        scale.clamp(0.25, 8.0)
    } else {
        1.0
    }
}

fn sanitize_fps(fps: f32) -> f32 {
    if fps.is_finite() {
        fps.clamp(1.0, 30.0)
    } else {
        DEFAULT_TARGET_FPS
    }
}
