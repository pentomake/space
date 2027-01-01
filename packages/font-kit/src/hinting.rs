// font-kit/src/hinting.rs
//
// Copyright © 2018 The Pathfinder Project Developers.
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Specifies how hinting (grid fitting) is to be performed (or not performed) for a glyph.
//!
//! This affects both outlines and rasterization.

/// Specifies how hinting (grid fitting) is to be performed (or not performed) for a glyph.
///
/// This affects both outlines and rasterization.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HintingOptions {
    None,

    Vertical(f32),

    VerticalSubpixel(f32),

    Full(f32),
}

impl HintingOptions {
    #[inline]
    pub fn grid_fitting_size(&self) -> Option<f32> {
        match *self {
            HintingOptions::None => None,
            HintingOptions::Vertical(size)
            | HintingOptions::VerticalSubpixel(size)
            | HintingOptions::Full(size) => Some(size),
        }
    }
}
