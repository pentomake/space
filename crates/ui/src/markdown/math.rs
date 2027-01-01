use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, LazyLock, Mutex, OnceLock, PoisonError};

use gpui::{
    AnyElement, App, Bounds, Element, ElementId, FontId, GlobalElementId, GlyphId, Hsla,
    InspectorElementId, LayoutId, Pixels, Point, SharedString, TextLayout, TextRun, Window, point,
    px, size,
};
use zatex::bundled::Face;
use zatex::{Formula, Item};

use super::link_presentation::{OffsetMap, OriginalText};
use super::render::{FlatText, range_rects};

const CACHE_CAPACITY: usize = 4096;

pub(crate) const MAX_INLINE_EMS: f32 = 12.0;

const CACHE_MAX_BYTES: usize = 8 * 1024 * 1024;

const SLOT_FAMILY: &str = "Geist";
const NBSP: char = '\u{00A0}';

const DISPLAY_PAD_Y: f32 = 6.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MathStyle {
    pub enabled: bool,
    pub face: Face,

    pub size: u16,
}

impl MathStyle {
    pub fn scale(self) -> f32 {
        f32::from(self.size) / 100.0
    }
}

impl Default for MathStyle {
    fn default() -> Self {
        Self {
            enabled: true,
            face: Face::Fira,
            size: crate::settings::MATH_SIZE_DEFAULT,
        }
    }
}

#[derive(Clone)]
pub struct MathSlot {
    pub range: Range<usize>,
    pub formula: Arc<Formula>,
    pub display: bool,
    pub scale: f32,
}

struct FormulaCache {
    entries: HashMap<(Face, bool), HashMap<Arc<str>, CachedFormula>>,

    order: std::collections::BTreeMap<u64, (Face, bool, Arc<str>)>,
    bytes: usize,
    tick: u64,
    capacity: usize,
    max_bytes: usize,
}

struct CachedFormula {
    formula: Option<Arc<Formula>>,
    used: u64,
    bytes: usize,
}

impl FormulaCache {
    fn new(capacity: usize, max_bytes: usize) -> Self {
        Self {
            entries: HashMap::new(),
            order: Default::default(),
            bytes: 0,
            tick: 0,
            capacity,
            max_bytes,
        }
    }

    fn options(display: bool) -> zatex::Options {
        if display {
            zatex::Options::display(1.0)
        } else {
            zatex::Options::inline(1.0)
        }
    }

    fn lookup(&mut self, tex: &str, display: bool, face: Face) -> Option<Option<Arc<Formula>>> {
        self.tick += 1;
        let tick = self.tick;
        let entry = self.entries.get_mut(&(face, display))?.get_mut(tex)?;
        if let Some(key) = self.order.remove(&entry.used) {
            self.order.insert(tick, key);
        }
        entry.used = tick;
        Some(entry.formula.clone())
    }

    fn insert(
        &mut self,
        tex: &str,
        display: bool,
        face: Face,
        formula: Option<Arc<Formula>>,
    ) -> Option<Arc<Formula>> {
        if let Some(cached) = self.lookup(tex, display, face) {
            return cached;
        }
        let tick = self.tick;
        let key: Arc<str> = tex.into();
        let bytes = key.len()
            + formula.as_ref().map_or(0, |formula| {
                formula.items.len() * std::mem::size_of::<Item>()
            });
        self.entries.entry((face, display)).or_default().insert(
            key.clone(),
            CachedFormula {
                formula: formula.clone(),
                used: tick,
                bytes,
            },
        );
        self.order.insert(tick, (face, display, key));
        self.bytes += bytes;
        while self.order.len() > self.capacity || self.bytes > self.max_bytes {
            let Some((_, (face, display, key))) = self.order.pop_first() else {
                break;
            };
            if let Some(entry) = self
                .entries
                .get_mut(&(face, display))
                .and_then(|entries| entries.remove(&key))
            {
                self.bytes -= entry.bytes;
            }
        }
        formula
    }

    #[cfg(test)]
    fn get(&mut self, tex: &str, display: bool, face: Face) -> Option<Arc<Formula>> {
        let options = Self::options(display);
        if tex.len() > options.max_bytes {
            return None;
        }
        if let Some(cached) = self.lookup(tex, display, face) {
            return cached;
        }
        let laid = lay_out(tex, face, &options);
        self.insert(tex, display, face, laid)
    }
}

fn lay_out(tex: &str, face: Face, options: &zatex::Options) -> Option<Arc<Formula>> {
    zatex::bundled::layout(tex, face, options)
        .ok()
        .map(Arc::new)
}

fn cache() -> std::sync::MutexGuard<'static, FormulaCache> {
    static CACHE: LazyLock<Mutex<FormulaCache>> =
        LazyLock::new(|| Mutex::new(FormulaCache::new(CACHE_CAPACITY, CACHE_MAX_BYTES)));
    CACHE.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn formula(tex: &str, display: bool, face: Face) -> Option<Arc<Formula>> {
    formula_with(tex, display, face, lay_out)
}

fn formula_with(
    tex: &str,
    display: bool,
    face: Face,
    lay_out: impl FnOnce(&str, Face, &zatex::Options) -> Option<Arc<Formula>>,
) -> Option<Arc<Formula>> {
    let options = FormulaCache::options(display);

    if tex.len() > options.max_bytes {
        return None;
    }
    if let Some(cached) = cache().lookup(tex, display, face) {
        return cached;
    }
    let laid = lay_out(tex, face, &options);
    cache().insert(tex, display, face, laid)
}

fn nbsp_em() -> f32 {
    static NBSP_EM: OnceLock<f32> = OnceLock::new();
    *NBSP_EM.get_or_init(|| {
        crate::typography::bundled_font_faces()
            .next()
            .and_then(|data| ttf_parser::Face::parse(data, 0).ok())
            .and_then(|face| {
                let advance = face.glyph_hor_advance(face.glyph_index(NBSP)?)?;
                Some(f32::from(advance) / f32::from(face.units_per_em()))
            })
            .unwrap_or(0.25)
    })
}

const FONTS: usize = zatex::bundled::FONTS as usize;

fn math_face(font: u8) -> Option<&'static ttf_parser::Face<'static>> {
    static FACES: [OnceLock<Option<ttf_parser::Face<'static>>>; FONTS] =
        [const { OnceLock::new() }; FONTS];
    FACES
        .get(usize::from(font))?
        .get_or_init(|| ttf_parser::Face::parse(zatex::bundled::font_at(font).data(), 0).ok())
        .as_ref()
}

pub(crate) fn span(formula: &Formula) -> Range<f32> {
    formula.left.min(formula.width).min(0.0)..formula.right.max(formula.width).max(0.0)
}

const MAX_SLOT_EMS: f32 = 8192.0;

pub(crate) fn slot_text(formula: &Formula, scale: f32) -> Option<String> {
    let span = span(formula);

    let width = if formula.width.is_finite() {
        (span.end - span.start) * scale
    } else {
        f32::NAN
    };
    let height = formula.height() * scale;

    let fits = |ems: f32| (0.0..=MAX_SLOT_EMS).contains(&ems);
    if !(fits(width) && fits(height.abs())) {
        return None;
    }
    let count = (width / nbsp_em()).ceil().max(1.0) as usize;
    Some(std::iter::repeat_n(NBSP, count).collect())
}

pub(crate) fn slot_font() -> gpui::Font {
    gpui::font(SLOT_FAMILY)
}

pub(crate) fn line_height(flat: &FlatText, line_height: f32, size: f32, window: &Window) -> f32 {
    let text_system = window.text_system();
    line_height_with(flat, line_height, size, |font| {
        let id = text_system.resolve_font(font);
        (
            f32::from(text_system.ascent(id, px(1.0))),
            -f32::from(text_system.descent(id, px(1.0))),
        )
    })
}

fn line_height_with(
    flat: &FlatText,
    line_height: f32,
    size: f32,
    mut metrics: impl FnMut(&gpui::Font) -> (f32, f32),
) -> f32 {
    if flat.math.iter().all(|slot| slot.display) {
        return line_height;
    }
    let mut half = 0.0f32;

    let mut slots: Vec<&MathSlot> = flat.math.iter().filter(|slot| !slot.display).collect();
    slots.sort_by_key(|slot| slot.range.start);
    let mut next_slot = 0;
    let (mut first_run, mut first_run_at) = (0, 0);
    let mut start = 0;
    for line in flat.text.split('\n') {
        let range = start..start + line.len();
        start = range.end + 1;
        while next_slot < slots.len() && slots[next_slot].range.start < range.start {
            next_slot += 1;
        }
        let begin = next_slot;
        while next_slot < slots.len() && range.contains(&slots[next_slot].range.start) {
            next_slot += 1;
        }
        let line_slots = &slots[begin..next_slot];
        if line_slots.is_empty() {
            continue;
        }
        while first_run < flat.runs.len() && first_run_at + flat.runs[first_run].len <= range.start
        {
            first_run_at += flat.runs[first_run].len;
            first_run += 1;
        }
        let (mut ascent, mut descent) = (0.0f32, 0.0f32);
        let mut at = first_run_at;
        for run in &flat.runs[first_run..] {
            if at >= range.end {
                break;
            }
            let run_range = at..at + run.len;
            at = run_range.end;
            if run_range.end > range.start {
                let (run_ascent, run_descent) = metrics(&run.font);
                ascent = ascent.max(run_ascent);
                descent = descent.max(run_descent);
            }
        }
        let lift = (ascent - descent) / 2.0;
        for slot in line_slots {
            let (ascent, descent) = (
                slot.formula.ascent * slot.scale,
                slot.formula.descent * slot.scale,
            );
            half = half.max((ascent - lift).max(descent + lift));
        }
    }
    line_height.max((2.0 * half * size).ceil())
}

pub(crate) fn display_line_height(
    formula: &Formula,
    scale: f32,
    size: f32,
    line_height: f32,
) -> f32 {
    line_height.max((formula.height() * scale * size + 2.0 * DISPLAY_PAD_Y).ceil())
}

pub(crate) fn display_flat(
    tex: &str,
    formula: Arc<Formula>,
    scale: f32,
    color: Hsla,
) -> Option<FlatText> {
    let text = slot_text(&formula, scale)?;
    let source = format!("$${tex}$$");
    let range = 0..text.len();
    Some(FlatText {
        original: Some(OriginalText {
            offsets: OffsetMap {
                omissions: vec![(0..source.len(), range.clone())],
                prior: None,
            },
            text: source.into(),
        }),
        runs: vec![TextRun {
            len: text.len(),
            font: slot_font(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        }],
        text: text.into(),
        links: Vec::new(),
        code_ranges: Vec::new(),
        file_glyphs: Vec::new(),
        math: vec![MathSlot {
            range,
            formula,
            display: true,
            scale,
        }],
    })
}

pub(crate) fn color_at(runs: &[TextRun], at: usize) -> Option<Hsla> {
    let mut end = 0;
    runs.iter().find_map(|run| {
        end += run.len;
        (at < end).then_some(run.color)
    })
}

#[derive(Default)]
struct MathFonts([Option<Option<FontId>>; FONTS]);

impl gpui::Global for MathFonts {}

impl MathFonts {
    fn id(
        &mut self,
        font: u8,
        register: impl FnOnce(&'static zatex::MathFont) -> Option<FontId>,
    ) -> Option<FontId> {
        *self
            .0
            .get_mut(usize::from(font))?
            .get_or_insert_with(|| register(zatex::bundled::font_at(font)))
    }
}

fn register(
    text_system: &gpui::WindowTextSystem,
    font: &'static zatex::MathFont,
) -> Option<FontId> {
    if let Err(error) = text_system.add_fonts(vec![Cow::Borrowed(font.data())]) {
        tracing::warn!(%error, "failed to register a bundled math font");
    }
    let family = family_name(font.data())?;
    let id = text_system.resolve_font(&gpui::font(family.clone()));
    let bundled = is_bundled_face(text_system, id, &family, font.data());
    if !bundled {
        tracing::warn!(%family, "math font resolved to another copy; painting outlines");
    }
    bundled.then_some(id)
}

fn math_font_id(font: u8, window: &Window, cx: &mut App) -> Option<FontId> {
    cx.default_global::<MathFonts>()
        .id(font, |data| register(window.text_system(), data))
}

fn is_bundled_face(
    text_system: &gpui::WindowTextSystem,
    id: FontId,
    family: &str,
    data: &[u8],
) -> bool {
    let Ok(face) = ttf_parser::Face::parse(data, 0) else {
        return false;
    };
    let mut chars = Vec::new();
    if let Some(cmap) = face.tables().cmap {
        for subtable in cmap.subtables {
            if subtable.is_unicode() {
                subtable.codepoints(|code| chars.extend(char::from_u32(code)));
            }
        }
    }

    chars.retain(|c| {
        c.is_ascii_alphanumeric()
            || ('\u{0391}'..='\u{03C9}').contains(c)
            || ('\u{2190}'..='\u{22FF}').contains(c)
    });
    chars.sort_unstable();
    chars.dedup();
    if chars.is_empty() {
        return false;
    }
    let step = chars.len().div_ceil(32);

    let text: String = chars.iter().step_by(step).flat_map(|&c| [c, ' ']).collect();
    let run = TextRun {
        len: text.len(),
        font: gpui::font(family.to_owned()),
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = text_system.layout_line(&text, px(16.0), &[run], None);
    let mut checked = 0;
    for run in &line.runs {
        for glyph in &run.glyphs {
            let Some(c) = text[glyph.index..].chars().next() else {
                return false;
            };
            if c == ' ' {
                continue;
            }
            let expected = face.glyph_index(c).map(|glyph| u32::from(glyph.0));
            if run.font_id != id || expected != Some(glyph.id.0) {
                return false;
            }
            checked += 1;
        }
    }
    checked > 0
}

fn family_name(data: &[u8]) -> Option<String> {
    let face = ttf_parser::Face::parse(data, 0).ok()?;
    let names = face.names();
    [
        ttf_parser::name_id::TYPOGRAPHIC_FAMILY,
        ttf_parser::name_id::FAMILY,
    ]
    .into_iter()
    .find_map(|id| {
        names
            .into_iter()
            .filter(|name| name.name_id == id && name.is_unicode())
            .find_map(|name| name.to_string())
    })
}

pub(crate) fn paint_formula(
    formula: &Formula,
    origin: Point<Pixels>,
    font_size: Pixels,
    color: Hsla,
    window: &mut Window,
    cx: &mut App,
) {
    let scale = f32::from(font_size);

    let mut outlines: Option<OutlineSink> = None;

    let min_rule = 1.0 / window.scale_factor();
    for item in &formula.items {
        match *item {
            Item::Glyph {
                font,
                glyph,
                x,
                y,
                size,
            } => {
                let at = point(origin.x + px(x * scale), origin.y + px(y * scale));
                if let Some(font_id) = math_font_id(font, window, cx) {
                    window
                        .paint_glyph(
                            at,
                            font_id,
                            GlyphId(u32::from(glyph)),
                            px(size * scale),
                            color,
                        )
                        .ok();
                } else {
                    let sink = outlines.get_or_insert_with(OutlineSink::default);
                    zatex::bundled::font_at(font).outline(
                        glyph,
                        size * scale,
                        at.x.into(),
                        at.y.into(),
                        sink,
                    );
                }
            }
            Item::Rule {
                x,
                y,
                width,
                height,
            } => window.paint_quad(gpui::fill(
                Bounds::new(
                    point(origin.x + px(x * scale), origin.y + px(y * scale)),
                    size(px(width * scale), px((height * scale).max(min_rule))),
                ),
                color,
            )),
        }
    }
    if let Some(sink) = outlines
        && let Ok(path) = sink.0.build()
    {
        window.paint_path(path, color);
    }
}

struct OutlineSink(gpui::PathBuilder);

impl Default for OutlineSink {
    fn default() -> Self {
        Self(gpui::PathBuilder::fill().with_style(gpui::PathStyle::Fill(
            gpui::FillOptions::default().with_fill_rule(gpui::FillRule::NonZero),
        )))
    }
}

impl zatex::PathSink for OutlineSink {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to(point(px(x), px(y)));
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to(point(px(x), px(y)));
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.0.curve_to(point(px(x), px(y)), point(px(x1), px(y1)));
    }
    fn cubic_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.0.cubic_bezier_to(
            point(px(x), px(y)),
            point(px(x1), px(y1)),
            point(px(x2), px(y2)),
        );
    }
    fn close(&mut self) {
        self.0.close();
    }
}

pub(crate) struct MathGlyphs {
    pub id: SharedString,
    pub child: AnyElement,
    pub layout: TextLayout,

    pub slots: Vec<(MathSlot, Hsla)>,
}

impl gpui::IntoElement for MathGlyphs {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

type Placed = (Arc<Formula>, Point<Pixels>, Pixels, Hsla);

impl Element for MathGlyphs {
    type RequestLayoutState = ();
    type PrepaintState = Vec<Placed>;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone().into())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<Placed> {
        self.child.prepaint(window, cx);
        let font_size = window.text_style().font_size.to_pixels(window.rem_size());
        let line_height = self.layout.line_height();
        let mut placed = Vec::with_capacity(self.slots.len());
        for (slot, color) in &self.slots {
            let rects = range_rects(&self.layout, &slot.range, 0.0, 0.0);
            let Some(&rect) = rects.first() else {
                continue;
            };
            let Some(line) = self.layout.line_layout_for_index(slot.range.start) else {
                continue;
            };
            let formula = &slot.formula;

            let span = span(formula);
            let mut math_size = font_size * slot.scale;

            let room = f32::from(bounds.origin.x + bounds.size.width - rect.origin.x);

            if room <= 0.0 {
                continue;
            }
            let wide = f32::from(math_size) * (span.end - span.start);
            if wide > room {
                math_size *= room / wide;
            }
            let baseline = if slot.display {
                rect.origin.y
                    + (line_height - math_size * formula.height()) / 2.0
                    + math_size * formula.ascent
            } else {
                let line = &line.unwrapped_layout;
                rect.origin.y + (line_height - line.ascent - line.descent) / 2.0 + line.ascent
            };

            let scale = f32::from(math_size);

            let painted = scale * (span.end - span.start);
            let slack = if rects.len() == 1 {
                ((f32::from(rect.size.width) - painted).max(0.0) / 2.0)
                    .min((room - painted).max(0.0))
            } else {
                0.0
            };
            let x = rect.origin.x + px(slack - scale * span.start);
            placed.push((formula.clone(), point(x, baseline), math_size, *color));
        }
        placed
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        placed: &mut Vec<Placed>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
        for (formula, origin, font_size, color) in placed.iter() {
            paint_formula(formula, *origin, *font_size, *color, window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formulas_are_cached_by_source_and_style() {
        let first = formula(r"\frac{a}{b}", false, Face::Fira).expect("lays out");
        let again = formula(r"\frac{a}{b}", false, Face::Fira).expect("lays out");
        assert!(
            Arc::ptr_eq(&first, &again),
            "a repeat lookup reuses the layout"
        );
        let display = formula(r"\frac{a}{b}", true, Face::Fira).expect("lays out");
        assert!(!Arc::ptr_eq(&first, &display));
        assert!(display.height() > first.height(), "display style is taller");

        assert!(formula(r"\notacommand", false, Face::Fira).is_none());
        assert!(formula(r"\notacommand", false, Face::Fira).is_none());
    }

    #[test]
    fn the_cache_stays_under_its_byte_bound() {
        let mut cache = FormulaCache::new(CACHE_CAPACITY, 1024 * 1024);
        let mut kept = 0;
        for i in 0..24 {
            let row = format!("{}x", "x&".repeat(49));
            let rows = vec![row; 100].join(r"\\");
            let tex = format!(r"{i}\begin{{matrix}}{rows}\end{{matrix}}");
            let laid = cache.get(&tex, true, Face::Fira).expect("lays out");
            assert!(laid.items.len() > 5_000);
            let held: usize = cache
                .entries
                .values()
                .flat_map(HashMap::values)
                .map(|entry| entry.bytes)
                .sum();
            assert_eq!(held, cache.bytes);
            assert!(cache.bytes <= cache.max_bytes, "{}", cache.bytes);
            kept = cache.order.len();
        }
        assert!(kept > 1 && kept < 24, "{kept}");

        let long = "x".repeat(zatex::Options::default().max_bytes + 1);
        let (count, bytes) = (cache.order.len(), cache.bytes);
        assert!(cache.get(&long, false, Face::Fira).is_none());
        assert_eq!((cache.order.len(), cache.bytes), (count, bytes));

        let mut cache = FormulaCache::new(2, CACHE_MAX_BYTES);
        let a = cache.get("a", false, Face::Fira).unwrap();
        cache.get("b", false, Face::Fira);
        assert!(Arc::ptr_eq(&a, &cache.get("a", false, Face::Fira).unwrap()));
        cache.get("c", false, Face::Fira);
        let entries = &cache.entries[&(Face::Fira, false)];
        assert!(entries.contains_key("a") && !entries.contains_key("b"));
    }

    #[test]
    fn formulas_are_cached_per_face() {
        let tex = r"\mathcal{L} = \int_0^1 f(x)\,dx";
        let fira = formula(tex, false, Face::Fira).expect("lays out");
        let stix = formula(tex, false, Face::StixTwo).expect("lays out");
        assert!(!Arc::ptr_eq(&fira, &stix), "each face keeps its own layout");
        assert!(Arc::ptr_eq(
            &stix,
            &formula(tex, false, Face::StixTwo).unwrap()
        ));
        assert!(Arc::ptr_eq(
            &fira,
            &formula(tex, false, Face::Fira).unwrap()
        ));
        let options = zatex::Options::inline(1.0);
        for (face, laid) in [(Face::Fira, &fira), (Face::StixTwo, &stix)] {
            let fresh = zatex::bundled::layout(tex, face, &options).unwrap();
            assert_eq!(laid.items, fresh.items, "{face:?}");
        }
        assert_ne!(fira.width, stix.width, "the faces set differently");
    }

    #[derive(Default)]
    struct CountingSink(usize);

    impl zatex::PathSink for CountingSink {
        fn move_to(&mut self, _: f32, _: f32) {
            self.0 += 1;
        }
        fn line_to(&mut self, _: f32, _: f32) {
            self.0 += 1;
        }
        fn quad_to(&mut self, _: f32, _: f32, _: f32, _: f32) {
            self.0 += 1;
        }
        fn cubic_to(&mut self, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32) {
            self.0 += 1;
        }
        fn close(&mut self) {}
    }

    #[test]
    fn every_face_sets_and_paints_through_the_bundled_table() {
        let stix = Face::StixTwo.index();
        let tex = r"\mathcal{L} = \int_0^1 \frac{x^2}{2}\,dx + \alpha";
        for face in Face::ALL {
            let laid = formula(tex, true, face).unwrap();
            let mut fonts = Vec::new();
            let mut painted = CountingSink::default();
            for item in &laid.items {
                if let Item::Glyph { font, glyph, .. } = *item {
                    assert!(usize::from(font) < FONTS, "{face:?}");
                    let parsed = math_face(font).unwrap();
                    assert!(
                        parsed
                            .glyph_hor_advance(ttf_parser::GlyphId(glyph))
                            .is_some()
                    );
                    zatex::bundled::font_at(font).outline(glyph, 16.0, 0.0, 0.0, &mut painted);
                    fonts.push(font);
                }
            }
            assert!(painted.0 > 0, "{face:?} paints");

            assert!(fonts.contains(&face.index()), "{face:?}");
            assert!(
                fonts
                    .iter()
                    .all(|&font| font == face.index() || font == stix),
                "{face:?}: {fonts:?}"
            );
        }

        let fira = formula(r"\mathcal{L}", false, Face::Fira).unwrap();
        assert!(fira.items.iter().any(|item| matches!(
            *item,
            Item::Glyph { font, .. } if font == stix
        )));
    }

    #[test]
    fn math_fonts_register_only_the_faces_glyphs_use() {
        let mut fonts = MathFonts::default();
        let mut registered = Vec::new();
        let laid = formula(r"\mathcal{L} + x", false, Face::Fira).unwrap();
        for _ in 0..2 {
            for item in &laid.items {
                if let Item::Glyph { font, .. } = *item {
                    fonts.id(font, |data| {
                        registered.push(font);
                        assert!(std::ptr::eq(data, zatex::bundled::font_at(font)));
                        Some(FontId(usize::from(font)))
                    });
                }
            }
        }
        registered.sort_unstable();
        assert_eq!(
            registered,
            [Face::Fira.index(), Face::StixTwo.index()],
            "each used face once, no other"
        );
        assert_eq!(
            fonts.0.iter().filter(|id| id.is_some()).count(),
            2,
            "untouched faces stay unregistered"
        );

        let euler = Face::Euler.index();
        assert_eq!(fonts.id(euler, |_| None), None);
        assert_eq!(fonts.id(euler, |_| unreachable!()), None);

        assert_eq!(fonts.id(zatex::bundled::FONTS, |_| unreachable!()), None);
    }

    #[test]
    fn slots_cover_the_formula_in_whole_spaces() {
        let wide = formula(r"a + b + c + d", false, Face::Fira).unwrap();
        let text = slot_text(&wide, 1.0).unwrap();
        assert!(text.chars().all(|c| c == NBSP));
        let count = text.chars().count() as f32;
        assert!(count * nbsp_em() >= wide.width);
        assert!((count - 1.0) * nbsp_em() < wide.width);

        assert!(nbsp_em() > 0.1 && nbsp_em() < 0.5);
    }

    #[test]
    fn negative_space_stays_inside_the_slot() {
        let formula = formula(r"a\hspace{-5em}b", false, Face::Fira).unwrap();
        assert!(formula.width < 0.0, "the advance runs backwards");
        let span = span(&formula);
        assert!(span.start < -4.0 && span.end > 0.0, "{span:?}");

        let count = slot_text(&formula, 1.0).unwrap().chars().count() as f32;
        assert!(count * nbsp_em() >= span.end - span.start);

        let plain = self::formula("x+y", false, Face::Fira).unwrap();
        let span = self::span(&plain);
        assert!(span.start >= 0.0 && (span.end - plain.width).abs() < 0.2);
    }

    fn ruled(width: f32) -> Formula {
        Formula {
            width,
            ascent: 0.75,
            descent: 0.25,
            left: 0.0,
            right: width,
            items: vec![Item::Rule {
                x: 0.0,
                y: -0.75,
                width,
                height: 1.0,
            }],
        }
    }

    #[test]
    fn slots_refuse_formulas_too_big_to_set() {
        let edge = slot_text(&ruled(MAX_SLOT_EMS), 1.0).expect("fits");
        assert!(edge.len() <= 2 * (MAX_SLOT_EMS / nbsp_em()).ceil() as usize);
        assert!(edge.len() < 128 * 1024, "{}", edge.len());

        for (formula, scale) in [
            (ruled(1e7), 1.0),
            (ruled(MAX_SLOT_EMS * 2.0), 1.0),
            (ruled(MAX_SLOT_EMS * 0.75), 2.0),
            (ruled(f32::INFINITY), 1.0),
            (ruled(f32::NAN), 1.0),
            (ruled(10.0), f32::NAN),
            (ruled(10.0), -1.0),
        ] {
            assert!(
                slot_text(&formula, scale).is_none(),
                "{} @ {scale}",
                formula.width
            );
        }

        let tall = Formula {
            ascent: 1e7,
            ..ruled(1.0)
        };
        assert!(slot_text(&tall, 1.0).is_none());
        let nan = Formula {
            descent: f32::NAN,
            ..ruled(1.0)
        };
        assert!(slot_text(&nan, 1.0).is_none());
        assert!(display_flat("x", Arc::new(ruled(1e7)), 1.0, gpui::black()).is_none());
    }

    #[test]
    fn formulas_too_big_to_set_show_their_source() {
        let tex = r"\text{too wide to set (slot test)}";
        let laid = formula_with(tex, false, Face::Fira, |_, _, _| Some(Arc::new(ruled(1e7))))
            .expect("cached");
        assert_eq!(laid.width, 1e7);
        let flat = inline(&[("so ", false), (tex, true)]);
        assert!(flat.math.is_empty(), "no slot");
        assert_eq!(flat.text.as_ref(), format!("so ${tex}$"));
        assert_eq!(flat.code_ranges.len(), 1, "shown as inline code");
    }

    #[test]
    fn layout_runs_outside_the_cache_lock() {
        use std::sync::mpsc;
        use std::time::Duration;
        let (started, on_start) = mpsc::channel();
        let (release, on_release) = mpsc::channel::<()>();
        let slow = r"\text{slow layout (lock test)}";
        let blocked = std::thread::spawn(move || {
            formula_with(slow, false, Face::Fira, |tex, face, options| {
                started.send(()).unwrap();
                on_release.recv().unwrap();
                lay_out(tex, face, options)
            })
        });
        on_start.recv().unwrap();

        let (done, on_done) = mpsc::channel();
        std::thread::spawn(move || {
            let hit = formula("x", false, Face::Fira).is_some();
            let miss = formula(r"\text{fresh (lock test)}", true, Face::Fira).is_some();
            done.send(hit && miss).unwrap();
        });
        let finished = on_done.recv_timeout(Duration::from_secs(10));

        let first = formula_with(slow, false, Face::Fira, lay_out).expect("lays out");
        release.send(()).unwrap();
        let late = blocked.join().unwrap().expect("lays out");
        assert_eq!(finished, Ok(true), "a slow layout blocked other lookups");
        assert!(Arc::ptr_eq(&first, &late));
        assert!(Arc::ptr_eq(
            &first,
            &formula(slow, false, Face::Fira).unwrap()
        ));
    }

    #[test]
    fn slots_scale_with_the_math_size() {
        let wide = formula(r"a + b + c + d", false, Face::Fira).unwrap();
        let count = |scale: f32| slot_text(&wide, scale).unwrap().chars().count() as f32;

        let span = span(&wide);
        let normal = ((span.end - span.start) / nbsp_em()).ceil();
        assert_eq!(count(1.0), normal);

        for scale in [0.75, 1.35, 2.0] {
            let scaled = count(scale);
            assert!(scaled * nbsp_em() >= scale * (span.end - span.start));
            assert!((scaled - normal * scale).abs() <= 1.0, "{scale}: {scaled}");
        }
        assert_eq!(MathStyle::default().scale(), 1.0);
        assert_eq!(
            MathStyle {
                size: 135,
                ..Default::default()
            }
            .scale(),
            1.35
        );
    }

    #[test]
    fn display_blocks_scale_the_formula_but_not_its_padding() {
        let laid = formula(r"\int_0^1 \frac{x^2}{2}\,dx", true, Face::Fira).unwrap();
        let normal = display_line_height(&laid, 1.0, 14.0, 22.0);
        assert_eq!(
            normal,
            22.0f32.max((laid.height() * 14.0 + 2.0 * DISPLAY_PAD_Y).ceil())
        );
        let larger = display_line_height(&laid, 1.5, 14.0, 22.0);
        let grown = larger - 2.0 * DISPLAY_PAD_Y;
        let formula = normal - 2.0 * DISPLAY_PAD_Y;
        assert!((grown - 1.5 * formula).abs() <= 2.0, "{normal} -> {larger}");

        let width = |scale| {
            display_flat("x", laid.clone(), scale, gpui::black())
                .unwrap()
                .text
                .len()
        };
        assert!(width(1.5) > width(1.0));
        assert_eq!(
            display_flat("x", laid.clone(), 1.5, gpui::black())
                .unwrap()
                .math[0]
                .scale,
            1.5
        );
    }

    fn inline(parts: &[(&str, bool)]) -> FlatText {
        let runs: Vec<_> = parts
            .iter()
            .map(|&(text, math)| crate::markdown::parser::InlineRun {
                text: text.into(),
                style: crate::markdown::parser::InlineStyle {
                    math,
                    ..Default::default()
                },
            })
            .collect();
        crate::markdown::render::flatten_runs(&runs, &crate::theme::Theme::dark(), false)
    }

    fn inline_at(parts: &[(&str, bool)], scale: f32) -> FlatText {
        let mut flat = inline(parts);
        for slot in &mut flat.math {
            slot.scale = scale;
        }
        flat
    }

    #[test]
    fn line_height_follows_the_metrics_gpui_sets_the_baseline_with() {
        const GEIST: (f32, f32) = (1.005, 0.295);
        let geist = |_: &gpui::Font| GEIST;
        let short = inline(&[("so ", false), ("x^2", true)]);
        assert_eq!(line_height_with(&short, 22.0, 14.0, geist), 22.0);
        let mut tall = inline(&[("so ", false), (r"\frac{a^2}{b_1}", true)]);
        let grown = line_height_with(&tall, 22.0, 14.0, geist);
        assert!(grown > 22.0 && grown < 40.0, "{grown}");

        tall.runs[0].font.family = "Tall".into();
        let lifted = line_height_with(&tall, 22.0, 14.0, |font| {
            if font.family.as_ref() == "Tall" {
                (1.6, 0.3)
            } else {
                GEIST
            }
        });
        assert!(lifted > grown, "{lifted} vs {grown}");

        let mut apart = inline(&[
            ("Tall\n", false),
            ("so ", false),
            (r"\frac{a^2}{b_1}", true),
        ]);
        apart.runs[0].font.family = "Tall".into();
        let lone = line_height_with(&apart, 22.0, 14.0, |font| {
            if font.family.as_ref() == "Tall" {
                (1.6, 0.3)
            } else {
                GEIST
            }
        });
        assert_eq!(lone, grown);

        let display = display_flat(
            r"\frac{a^2}{b_1}",
            formula(r"\frac{a^2}{b_1}", true, Face::Fira).unwrap(),
            1.0,
            gpui::black(),
        )
        .unwrap();
        assert_eq!(line_height_with(&display, 22.0, 14.0, geist), 22.0);
    }

    #[test]
    fn line_height_growth_scales_with_the_math_size() {
        const GEIST: (f32, f32) = (1.005, 0.295);
        let geist = |_: &gpui::Font| GEIST;
        let parts = [("so ", false), (r"\frac{a^2}{b_1}", true)];
        let at = |scale: f32| line_height_with(&inline_at(&parts, scale), 0.0, 14.0, geist);

        let laid = formula(r"\frac{a^2}{b_1}", false, Face::Fira).unwrap();
        let lift = (GEIST.0 - GEIST.1) / 2.0;
        let half = (laid.ascent - lift).max(laid.descent + lift);
        assert_eq!(at(1.0), (2.0 * half * 14.0).ceil());
        let (normal, larger) = (at(1.0), at(1.5));
        let scaled = 2.0 * (1.5 * laid.ascent - lift).max(1.5 * laid.descent + lift) * 14.0;
        assert_eq!(larger, scaled.ceil());
        assert!(larger > normal * 1.3, "{normal} -> {larger}");
        assert!(at(0.75) < normal);

        let short = inline_at(&[("so ", false), ("x", true)], 1.5);
        assert_eq!(line_height_with(&short, 22.0, 14.0, geist), 22.0);
    }

    #[test]
    fn display_math_copies_its_delimited_source() {
        let formula = formula(r"\sum_{i=1}^n i", true, Face::Fira).unwrap();
        let flat = display_flat(r"\sum_{i=1}^n i", formula, 1.0, gpui::black()).unwrap();
        let original = flat.original.as_ref().unwrap();
        assert_eq!(original.text.as_ref(), r"$$\sum_{i=1}^n i$$");
        assert_eq!(original.offsets.original(0), 0);
        assert_eq!(
            original.offsets.original(flat.text.len()),
            original.text.len()
        );
        assert_eq!(flat.math[0].range, 0..flat.text.len());
        assert_eq!(
            flat.runs.iter().map(|run| run.len).sum::<usize>(),
            flat.text.len()
        );
    }

    #[test]
    fn soft_wraps_never_split_a_slot_that_fits_its_row() {
        let (_native, text_system) = crate::typography::native_text_system();
        let flat = inline(&[
            ("The cost is ", false),
            (r"O(n^2) + \frac{a}{b}", true),
            (" per step, so ", false),
            (r"\sum_{i=1}^n i", true),
            (" is the total (", false),
            (r"x_1 + y_2", true),
            ("), with ", false),
            (r"\alpha", true),
            (", ", false),
            (r"\beta", true),
            (" and ", false),
            (r"\gamma \cdot \delta", true),
            (" glued to words like f", false),
            ("x", true),
            ("y around it.", false),
        ]);
        let font_size = px(14.0);
        let full = text_system
            .shape_text(flat.text.clone(), font_size, &flat.runs, None, None)
            .unwrap();
        let unwrapped = &full[0].unwrapped_layout;

        let widest = flat
            .math
            .iter()
            .map(|slot| {
                let start = flat.text[..slot.range.start]
                    .rfind(' ')
                    .map_or(0, |at| at + 1);
                let end = flat.text[slot.range.end..]
                    .find(' ')
                    .map_or(flat.text.len(), |at| slot.range.end + at);
                unwrapped.x_for_index(end) - unwrapped.x_for_index(start)
            })
            .fold(px(0.0), Pixels::max);
        let mut width = f32::from(widest).ceil() + 1.0;
        let mut wraps = 0;
        while width < f32::from(unwrapped.width) {
            let lines = text_system
                .shape_text(
                    flat.text.clone(),
                    font_size,
                    &flat.runs,
                    Some(px(width)),
                    None,
                )
                .unwrap();
            let line = &lines[0];
            for boundary in &line.wrap_boundaries {
                wraps += 1;
                let at =
                    line.unwrapped_layout.runs[boundary.run_ix].glyphs[boundary.glyph_ix].index;
                for slot in &flat.math {
                    assert!(
                        at <= slot.range.start || at >= slot.range.end,
                        "a {width}px row splits the slot {:?} at {at}",
                        slot.range
                    );
                }
            }
            width += 0.5;
        }
        assert!(wraps > 100, "the sweep wraps around every slot ({wraps})");
    }

    #[test]
    fn bundled_math_faces_register_one_by_one_and_verify() {
        let (_native, text_system) = crate::typography::native_text_system();

        for index in 0..zatex::bundled::FONTS {
            let font = zatex::bundled::font_at(index);
            let family = family_name(font.data()).unwrap();
            let id = register(&text_system, font);
            assert!(id.is_some(), "{family}");
            assert_eq!(id, Some(text_system.resolve_font(&gpui::font(family))));
        }

        let geist = text_system.resolve_font(&slot_font());
        assert!(!is_bundled_face(
            &text_system,
            geist,
            "Geist",
            zatex::bundled::font_at(0).data()
        ));
    }

    #[test]
    fn bundled_math_families_resolve_by_name() {
        let names: Vec<String> = (0..zatex::bundled::FONTS)
            .filter_map(|index| family_name(zatex::bundled::font_at(index).data()))
            .collect();
        assert_eq!(
            names,
            [
                "Fira Math",
                "STIX Two Math",
                "NewComputerModern Math",
                "Libertinus Math",
                "TeX Gyre Pagella Math",
                "Euler Math",
            ]
        );
    }
}
