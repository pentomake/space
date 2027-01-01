// font-kit/src/metrics.rs
//
// Copyright © 2018 The Pathfinder Project Developers.
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Various metrics that apply to the entire font.
//!
//! For OpenType fonts, these mostly come from the `OS/2` table.

use pathfinder_geometry::rect::RectF;

#[derive(Clone, Copy, Debug)]
pub struct Metrics {
    pub units_per_em: u32,

    pub ascent: f32,

    pub descent: f32,

    pub line_gap: f32,

    pub underline_position: f32,

    pub underline_thickness: f32,

    pub cap_height: f32,

    pub x_height: f32,

    pub bounding_box: RectF,
}
