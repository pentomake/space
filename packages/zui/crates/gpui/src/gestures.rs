use std::time::Duration;

use crate::{Pixels, Point, px};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GestureTuning {
    pub touch_slop: Pixels,

    pub multi_tap_interval: Duration,

    pub multi_tap_slop: Pixels,

    pub long_press_duration: Duration,

    pub momentum_decay_per_ms: f32,

    pub min_fling_velocity: f32,
}

impl Default for GestureTuning {
    fn default() -> Self {
        Self {
            touch_slop: px(8.),
            multi_tap_interval: Duration::from_millis(400),
            multi_tap_slop: px(16.),
            long_press_duration: Duration::from_millis(500),
            momentum_decay_per_ms: 0.998,
            min_fling_velocity: 50.,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GestureKinds {
    pub tap: bool,

    pub long_press: bool,

    pub pan: bool,

    pub pinch: bool,
}

impl GestureKinds {
    pub const NONE: Self = Self {
        tap: false,
        long_press: false,
        pan: false,
        pinch: false,
    };

    pub const ALL: Self = Self {
        tap: true,
        long_press: true,
        pan: true,
        pinch: true,
    };
}

#[derive(Clone, Debug, Default)]
pub struct LongPressEvent {
    pub position: Point<Pixels>,
}

pub trait PlatformGestures {
    fn tuning(&self) -> GestureTuning {
        GestureTuning::default()
    }

    fn native_recognizers(&self) -> GestureKinds {
        GestureKinds::NONE
    }
}

pub struct NullPlatformGestures;

impl PlatformGestures for NullPlatformGestures {}
