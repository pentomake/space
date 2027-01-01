// font-kit/src/loader.rs
//
// Copyright © 2018 The Pathfinder Project Developers.
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Provides a common interface to the platform-specific API that loads, parses, and rasterizes
//! fonts.

use log::warn;
use pathfinder_geometry::rect::{RectF, RectI};
use pathfinder_geometry::transform2d::Transform2F;
use pathfinder_geometry::vector::Vector2F;
use std::sync::Arc;

use crate::canvas::{Canvas, RasterizationOptions};
use crate::error::{FontLoadingError, GlyphLoadingError};
use crate::file_type::FileType;
use crate::handle::Handle;
use crate::hinting::HintingOptions;
use crate::metrics::Metrics;
use crate::outline::OutlineSink;
use crate::properties::Properties;

#[cfg(not(target_arch = "wasm32"))]
use std::fs::File;
#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;

pub trait Loader: Clone + Sized {
    type NativeFont: 'static;

    fn from_bytes(font_data: Arc<Vec<u8>>, font_index: u32) -> Result<Self, FontLoadingError>;

    #[cfg(not(target_arch = "wasm32"))]
    fn from_file(file: &mut File, font_index: u32) -> Result<Self, FontLoadingError>;

    #[cfg(not(target_arch = "wasm32"))]
    fn from_path<P>(path: P, font_index: u32) -> Result<Self, FontLoadingError>
    where
        P: AsRef<Path>,
    {
        Loader::from_file(&mut File::open(path)?, font_index)
    }

    unsafe fn from_native_font(native_font: &Self::NativeFont) -> Self;

    fn from_handle(handle: &Handle) -> Result<Self, FontLoadingError> {
        match handle {
            Handle::Memory { bytes, font_index } => Self::from_bytes((*bytes).clone(), *font_index),
            #[cfg(not(target_arch = "wasm32"))]
            Handle::Path { path, font_index } => Self::from_path(path, *font_index),
            #[cfg(target_arch = "wasm32")]
            Handle::Path { .. } => Err(FontLoadingError::NoFilesystem),
            Handle::Native { .. } => {
                if let Some(native) = handle.native_as::<Self::NativeFont>() {
                    unsafe { Ok(Self::from_native_font(native)) }
                } else {
                    Err(FontLoadingError::UnknownFormat)
                }
            }
        }
    }

    fn analyze_bytes(font_data: Arc<Vec<u8>>) -> Result<FileType, FontLoadingError>;

    #[cfg(not(target_arch = "wasm32"))]
    fn analyze_file(file: &mut File) -> Result<FileType, FontLoadingError>;

    #[inline]
    #[cfg(not(target_arch = "wasm32"))]
    fn analyze_path<P>(path: P) -> Result<FileType, FontLoadingError>
    where
        P: AsRef<Path>,
    {
        <Self as Loader>::analyze_file(&mut File::open(path)?)
    }

    fn native_font(&self) -> Self::NativeFont;

    fn postscript_name(&self) -> Option<String>;

    fn full_name(&self) -> String;

    fn family_name(&self) -> String;

    fn is_monospace(&self) -> bool;

    fn properties(&self) -> Properties;

    fn glyph_count(&self) -> u32;

    fn glyph_for_char(&self, character: char) -> Option<u32>;

    #[inline]
    fn glyph_by_name(&self, _name: &str) -> Option<u32> {
        warn!("unimplemented");
        None
    }

    fn outline<S>(
        &self,
        glyph_id: u32,
        hinting_mode: HintingOptions,
        sink: &mut S,
    ) -> Result<(), GlyphLoadingError>
    where
        S: OutlineSink;

    fn typographic_bounds(&self, glyph_id: u32) -> Result<RectF, GlyphLoadingError>;

    fn advance(&self, glyph_id: u32) -> Result<Vector2F, GlyphLoadingError>;

    fn origin(&self, glyph_id: u32) -> Result<Vector2F, GlyphLoadingError>;

    fn metrics(&self) -> Metrics;

    fn handle(&self) -> Option<Handle> {
        self.copy_font_data()
            .map(|font_data| Handle::from_memory(font_data, 0))
    }

    fn copy_font_data(&self) -> Option<Arc<Vec<u8>>>;

    fn supports_hinting_options(
        &self,
        hinting_options: HintingOptions,
        for_rasterization: bool,
    ) -> bool;

    fn raster_bounds(
        &self,
        glyph_id: u32,
        point_size: f32,
        transform: Transform2F,
        _: HintingOptions,
        _: RasterizationOptions,
    ) -> Result<RectI, GlyphLoadingError> {
        let typographic_bounds = self.typographic_bounds(glyph_id)?;
        let typographic_raster_bounds =
            typographic_bounds * (point_size / self.metrics().units_per_em as f32);

        let new_origin = Vector2F::new(
            typographic_raster_bounds.origin_x(),
            -typographic_raster_bounds.origin_y() - typographic_raster_bounds.height(),
        );
        let typographic_raster_bounds = RectF::new(new_origin, typographic_raster_bounds.size());
        Ok((transform * typographic_raster_bounds).round_out().to_i32())
    }

    fn rasterize_glyph(
        &self,
        canvas: &mut Canvas,
        glyph_id: u32,
        point_size: f32,
        transform: Transform2F,
        hinting_options: HintingOptions,
        rasterization_options: RasterizationOptions,
    ) -> Result<(), GlyphLoadingError>;

    fn get_fallbacks(&self, text: &str, locale: &str) -> FallbackResult<Self>;

    fn load_font_table(&self, table_tag: u32) -> Option<Box<[u8]>>;
}

#[derive(Debug)]
pub struct FallbackResult<Font> {
    pub fonts: Vec<FallbackFont<Font>>,

    pub valid_len: usize,
}

#[derive(Debug)]
pub struct FallbackFont<Font> {
    pub font: Font,

    pub scale: f32,
}
