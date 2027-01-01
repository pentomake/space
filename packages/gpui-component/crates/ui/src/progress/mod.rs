mod progress;
mod progress_circle;

pub use progress::Progress;
pub use progress_circle::ProgressCircle;

use std::cell::Cell;

pub(crate) struct ProgressState {
    pub(crate) value: f32,

    target: Cell<f32>,
}

impl ProgressState {
    pub(crate) fn new(value: f32) -> Self {
        Self {
            value,
            target: Cell::new(value),
        }
    }

    pub(crate) fn target(&self) -> f32 {
        self.target.get()
    }

    pub(crate) fn set_target(&self, value: f32) {
        self.target.set(value);
    }
}
