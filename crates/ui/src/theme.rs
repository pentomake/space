use std::sync::atomic::{AtomicU8, AtomicU32, Ordering};

use gpui::{App, Global, Hsla, SharedString, hsla};
use serde::{Deserialize, Serialize};
use space_syntax::HighlightKind;
use space_theme::{
    AccentPreset, AccentSelection, Color as ModelColor, SurfacePreference, SurfaceTreatment,
    ThemeRegistry, ThemeVariant,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AccentColor {
    #[default]
    #[serde(alias = "violet", alias = "indigo", alias = "red", alias = "purple")]
    Space,
    Orange,
    Amber,
    Green,
    #[serde(alias = "teal")]
    Cyan,
    Blue,
    Pink,
}

impl AccentColor {
    pub const ALL: [Self; 7] = [
        Self::Space,
        Self::Orange,
        Self::Amber,
        Self::Green,
        Self::Cyan,
        Self::Blue,
        Self::Pink,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Space => "Space",
            Self::Orange => "Orange",
            Self::Amber => "Amber",
            Self::Green => "Green",
            Self::Cyan => "Cyan",
            Self::Blue => "Blue",
            Self::Pink => "Pink",
        }
    }

    fn tokens(self, appearance: Appearance) -> AccentTokens {
        let (primary, strong) = match (self, appearance) {
            (Self::Space, Appearance::Dark) => {
                (oklch(0.673, 0.182, 276.935), oklch(0.585, 0.233, 277.117))
            }
            (Self::Space, Appearance::Light) => {
                (oklch(0.511, 0.262, 276.966), oklch(0.511, 0.262, 276.966))
            }
            (Self::Orange, Appearance::Dark) => (oklch(0.75, 0.18, 55.0), oklch(0.54, 0.19, 55.0)),
            (Self::Orange, Appearance::Light) => (oklch(0.50, 0.19, 55.0), oklch(0.50, 0.19, 55.0)),
            (Self::Amber, Appearance::Dark) => (oklch(0.80, 0.17, 84.0), oklch(0.52, 0.14, 84.0)),
            (Self::Amber, Appearance::Light) => (oklch(0.48, 0.14, 84.0), oklch(0.48, 0.14, 84.0)),
            (Self::Green, Appearance::Dark) => (oklch(0.75, 0.17, 150.0), oklch(0.50, 0.15, 150.0)),
            (Self::Green, Appearance::Light) => {
                (oklch(0.46, 0.14, 150.0), oklch(0.46, 0.14, 150.0))
            }
            (Self::Cyan, Appearance::Dark) => (oklch(0.76, 0.13, 205.0), oklch(0.49, 0.12, 205.0)),
            (Self::Cyan, Appearance::Light) => (oklch(0.45, 0.11, 205.0), oklch(0.45, 0.11, 205.0)),
            (Self::Blue, Appearance::Dark) => (oklch(0.70, 0.17, 255.0), oklch(0.50, 0.20, 255.0)),
            (Self::Blue, Appearance::Light) => (oklch(0.47, 0.21, 255.0), oklch(0.47, 0.21, 255.0)),
            (Self::Pink, Appearance::Dark) => (oklch(0.72, 0.18, 350.0), oklch(0.51, 0.20, 350.0)),
            (Self::Pink, Appearance::Light) => (oklch(0.48, 0.20, 350.0), oklch(0.48, 0.20, 350.0)),
        };
        AccentTokens {
            primary,
            strong,
            wash: match appearance {
                Appearance::Dark => strong.opacity(0.45),
                Appearance::Light => primary.opacity(0.10),
            },
            selection: primary.opacity(if appearance.is_dark() { 0.35 } else { 0.24 }),
            caret: primary,
            code_text: primary,
            code_wash: primary.opacity(match appearance {
                Appearance::Dark => 0.12,
                Appearance::Light => 0.10,
            }),
            activity: primary,
            glyph: GlyphPalette::for_accent(primary, strong, appearance),
        }
    }
}

impl From<AccentColor> for AccentPreset {
    fn from(value: AccentColor) -> Self {
        match value {
            AccentColor::Space => Self::Space,
            AccentColor::Orange => Self::Orange,
            AccentColor::Amber => Self::Amber,
            AccentColor::Green => Self::Green,
            AccentColor::Cyan => Self::Cyan,
            AccentColor::Blue => Self::Blue,
            AccentColor::Pink => Self::Pink,
        }
    }
}

impl From<AccentPreset> for AccentColor {
    fn from(value: AccentPreset) -> Self {
        match value {
            AccentPreset::Space => Self::Space,
            AccentPreset::Orange => Self::Orange,
            AccentPreset::Amber => Self::Amber,
            AccentPreset::Green => Self::Green,
            AccentPreset::Cyan => Self::Cyan,
            AccentPreset::Blue => Self::Blue,
            AccentPreset::Pink => Self::Pink,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GlyphPalette {
    pub light: Hsla,
    pub mid: Hsla,
    pub deep: Hsla,
}

impl GlyphPalette {
    fn for_accent(primary: Hsla, strong: Hsla, appearance: Appearance) -> Self {
        let mut light = primary;
        let mut deep = strong;
        match appearance {
            Appearance::Dark => {
                light.l = (light.l + 0.14).min(0.90);
                light.s *= 0.72;
            }
            Appearance::Light => {
                light.l = (light.l + 0.11).min(0.76);
                light.s *= 0.78;
                deep.l = (deep.l - 0.09).max(0.22);
            }
        }
        Self {
            light,
            mid: primary,
            deep,
        }
    }

    pub fn rows(self) -> [Hsla; 3] {
        [self.light, self.mid, self.deep]
    }
}

#[derive(Debug, Clone, Copy)]
struct AccentTokens {
    primary: Hsla,
    strong: Hsla,
    wash: Hsla,
    selection: Hsla,
    caret: Hsla,
    code_text: Hsla,
    code_wash: Hsla,
    activity: Hsla,
    glyph: GlyphPalette,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Appearance {
    #[default]
    Dark,
    Light,
}

impl Appearance {
    pub fn is_dark(self) -> bool {
        matches!(self, Self::Dark)
    }

    pub fn is_light(self) -> bool {
        matches!(self, Self::Light)
    }

    pub fn from_window(appearance: gpui::WindowAppearance) -> Self {
        use gpui::WindowAppearance::*;
        match appearance {
            Light | VibrantLight => Self::Light,
            Dark | VibrantDark => Self::Dark,
        }
    }
}

static CURRENT_APPEARANCE: AtomicU8 = AtomicU8::new(0);

static STYLE_GENERATION: AtomicU32 = AtomicU32::new(0);

pub fn current_appearance() -> Appearance {
    match CURRENT_APPEARANCE.load(Ordering::Relaxed) {
        1 => Appearance::Light,
        _ => Appearance::Dark,
    }
}

pub fn style_generation() -> u32 {
    STYLE_GENERATION.load(Ordering::Relaxed)
}

pub(crate) fn bump_style_generation() {
    STYLE_GENERATION.fetch_add(1, Ordering::Relaxed);
}

fn model_appearance(appearance: space_theme::Appearance) -> Appearance {
    match appearance {
        space_theme::Appearance::Dark => Appearance::Dark,
        space_theme::Appearance::Light => Appearance::Light,
    }
}

fn model_color(color: ModelColor) -> Hsla {
    let (h, s, l) = rgb_to_hsl(
        color.r as f32 / 255.0,
        color.g as f32 / 255.0,
        color.b as f32 / 255.0,
    );
    hsla(h, s, l, color.a as f32 / 255.0)
}

fn harden_model_foreground(
    color: ModelColor,
    backgrounds: &[ModelColor],
    minimum: f32,
    preferred_target: Option<ModelColor>,
) -> ModelColor {
    let minimum_contrast = |candidate: ModelColor| {
        backgrounds
            .iter()
            .map(|background| candidate.contrast(*background))
            .fold(f32::INFINITY, f32::min)
    };
    if minimum_contrast(color) >= minimum {
        return color;
    }
    let mut targets = Vec::with_capacity(3);
    if let Some(target) = preferred_target {
        targets.push(target);
    }
    targets.extend([ModelColor::BLACK, ModelColor::WHITE]);
    let mut best = color;
    let mut best_contrast = minimum_contrast(color);
    for target in targets {
        for step in 1..=100 {
            let candidate = color.mix(target, step as f32 / 100.0);
            let contrast = minimum_contrast(candidate);
            if contrast > best_contrast {
                best = candidate;
                best_contrast = contrast;
            }
            if contrast >= minimum {
                return candidate;
            }
        }
    }
    best
}

#[cfg(test)]
pub(crate) fn lock_appearance() -> std::sync::MutexGuard<'static, ()> {
    static APPEARANCE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    APPEARANCE_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn set_current_appearance(appearance: Appearance) {
    let encoded = match appearance {
        Appearance::Dark => 0,
        Appearance::Light => 1,
    };
    if CURRENT_APPEARANCE.swap(encoded, Ordering::Relaxed) != encoded {
        bump_style_generation();
    }
}

pub const INK_FILL_SCALE: f32 = 1.0;

pub const INK_HAIRLINE_SCALE: f32 = 1.35;

#[derive(Debug, Clone, PartialEq)]
pub struct SyntaxPalette {
    pub comment: Hsla,
    pub keyword: Hsla,
    pub string: Hsla,
    pub string_special: Hsla,
    pub escape: Hsla,
    pub number: Hsla,
    pub boolean: Hsla,
    pub type_name: Hsla,
    pub type_builtin: Hsla,
    pub constructor: Hsla,
    pub function: Hsla,
    pub function_builtin: Hsla,
    pub macro_name: Hsla,
    pub property: Hsla,
    pub constant: Hsla,
    pub variable: Hsla,
    pub variable_special: Hsla,
    pub parameter: Hsla,
    pub operator: Hsla,
    pub punctuation: Hsla,
    pub tag: Hsla,
    pub attribute: Hsla,
    pub label: Hsla,
    pub markup_heading: Hsla,
    pub markup_raw: Hsla,
    pub markup_link: Hsla,
    pub markup_reference: Hsla,
    pub markup_emphasis: Hsla,
    pub markup_strong: Hsla,
    pub invalid: Hsla,
}

impl SyntaxPalette {
    pub fn color(&self, kind: HighlightKind) -> Hsla {
        match kind {
            HighlightKind::Comment => self.comment,
            HighlightKind::Keyword => self.keyword,
            HighlightKind::String => self.string,
            HighlightKind::StringSpecial => self.string_special,
            HighlightKind::Escape => self.escape,
            HighlightKind::Number => self.number,
            HighlightKind::Boolean => self.boolean,
            HighlightKind::Type => self.type_name,
            HighlightKind::TypeBuiltin => self.type_builtin,
            HighlightKind::Constructor => self.constructor,
            HighlightKind::Function => self.function,
            HighlightKind::FunctionBuiltin => self.function_builtin,
            HighlightKind::Macro => self.macro_name,
            HighlightKind::Property => self.property,
            HighlightKind::Constant => self.constant,
            HighlightKind::Variable => self.variable,
            HighlightKind::VariableSpecial => self.variable_special,
            HighlightKind::Parameter => self.parameter,
            HighlightKind::Operator => self.operator,
            HighlightKind::Punctuation | HighlightKind::Embedded => self.punctuation,
            HighlightKind::Tag => self.tag,
            HighlightKind::Attribute => self.attribute,
            HighlightKind::Label => self.label,
            HighlightKind::MarkupHeading => self.markup_heading,
            HighlightKind::MarkupRaw => self.markup_raw,
            HighlightKind::MarkupLink => self.markup_link,
            HighlightKind::MarkupReference => self.markup_reference,
            HighlightKind::MarkupEmphasis => self.markup_emphasis,
            HighlightKind::MarkupStrong => self.markup_strong,
            HighlightKind::Invalid => self.invalid,
        }
    }

    fn from_variant(variant: &ThemeVariant, fallback: Self) -> Self {
        let color = |key: &str, fallback: Hsla| {
            variant
                .syntax
                .get(key)
                .copied()
                .map(model_color)
                .unwrap_or(fallback)
        };
        Self {
            comment: color("comment", fallback.comment),
            keyword: color("keyword", fallback.keyword),
            string: color("string", fallback.string),
            string_special: color("stringSpecial", fallback.string_special),
            escape: color("escape", fallback.escape),
            number: color("number", fallback.number),
            boolean: color("boolean", fallback.boolean),
            type_name: color("type", fallback.type_name),
            type_builtin: color("typeBuiltin", fallback.type_builtin),
            constructor: color("constructor", fallback.constructor),
            function: color("function", fallback.function),
            function_builtin: color("functionBuiltin", fallback.function_builtin),
            macro_name: color("macro", fallback.macro_name),
            property: color("property", fallback.property),
            constant: color("constant", fallback.constant),
            variable: color("variable", fallback.variable),
            variable_special: color("variableSpecial", fallback.variable_special),
            parameter: color("parameter", fallback.parameter),
            operator: color("operator", fallback.operator),
            punctuation: color("punctuation", fallback.punctuation),
            tag: color("tag", fallback.tag),
            attribute: color("attribute", fallback.attribute),
            label: color("label", fallback.label),
            markup_heading: color("markupHeading", fallback.markup_heading),
            markup_raw: color("markupRaw", fallback.markup_raw),
            markup_link: color("markupLink", fallback.markup_link),
            markup_reference: color("markupReference", fallback.markup_reference),
            markup_emphasis: color("markupEmphasis", fallback.markup_emphasis),
            markup_strong: color("markupStrong", fallback.markup_strong),
            invalid: color("invalid", fallback.invalid),
        }
    }

    fn dark(text: Hsla, comment: Hsla, danger: Hsla) -> Self {
        let indigo = git_graph_tone(oklch(0.673, 0.182, 276.935));
        let pink = git_graph_tone(oklch(0.718, 0.202, 349.761));
        let emerald = git_graph_tone(oklch(0.765, 0.177, 163.223));
        let amber = git_graph_tone(oklch(0.828, 0.189, 84.429));
        let red = git_graph_tone(danger);
        Self {
            comment,
            keyword: indigo,
            string: emerald,
            string_special: pink,
            escape: pink,
            number: amber,
            boolean: amber,
            type_name: amber,
            type_builtin: emerald,
            constructor: amber,
            function: indigo,
            function_builtin: pink,
            macro_name: pink,
            property: amber,
            constant: emerald,
            variable: text,
            variable_special: pink,
            parameter: text,
            operator: text,
            punctuation: text,
            tag: pink,
            attribute: amber,
            label: amber,
            markup_heading: indigo,
            markup_raw: emerald,
            markup_link: pink,
            markup_reference: amber,
            markup_emphasis: pink,
            markup_strong: indigo,
            invalid: red,
        }
    }

    fn light(text: Hsla, comment: Hsla, danger: Hsla) -> Self {
        let indigo = git_graph_tone(oklch(0.47, 0.20, 276.966));
        let pink = git_graph_tone(oklch(0.47, 0.17, 0.584));
        let emerald = git_graph_tone(oklch(0.46, 0.11, 163.225));
        let amber = git_graph_tone(oklch(0.47, 0.12, 48.998));
        let red = git_graph_tone(danger);
        Self {
            comment,
            keyword: indigo,
            string: emerald,
            string_special: pink,
            escape: pink,
            number: amber,
            boolean: amber,
            type_name: amber,
            type_builtin: emerald,
            constructor: amber,
            function: indigo,
            function_builtin: pink,
            macro_name: pink,
            property: amber,
            constant: emerald,
            variable: text,
            variable_special: pink,
            parameter: text,
            operator: text,
            punctuation: text,
            tag: pink,
            attribute: amber,
            label: amber,
            markup_heading: indigo,
            markup_raw: emerald,
            markup_link: pink,
            markup_reference: amber,
            markup_emphasis: pink,
            markup_strong: indigo,
            invalid: red,
        }
    }

    fn for_appearance(appearance: Appearance, text: Hsla, comment: Hsla, danger: Hsla) -> Self {
        match appearance {
            Appearance::Dark => Self::dark(text, comment, danger),
            Appearance::Light => Self::light(text, comment, danger),
        }
    }
}

fn git_graph_tone(mut color: Hsla) -> Hsla {
    color.s *= 0.72;
    color
}

#[derive(Debug, Clone)]
pub struct Theme {
    pub appearance: Appearance,

    pub variant_id: SharedString,

    pub family_id: SharedString,

    pub accent_selection: AccentSelection,

    pub wallpaper_color: Option<space_theme::Color>,

    pub surface_preference: SurfacePreference,

    pub surface_treatment: SurfaceTreatment,

    pub accent_color: AccentColor,

    pub bg: Hsla,

    pub surface: Hsla,

    pub surface_raised: Hsla,

    pub surface_card: Hsla,

    pub surface_dialog: Hsla,

    pub surface_overlay: Hsla,

    pub element_hover: Hsla,

    pub element_active: Hsla,

    pub border: Hsla,

    pub border_strong: Hsla,

    pub text: Hsla,

    pub text_muted: Hsla,

    pub text_faint: Hsla,

    pub text_dim: Hsla,

    pub solid: Hsla,

    pub on_solid: Hsla,

    pub accent: Hsla,

    pub accent_strong: Hsla,

    pub accent_wash: Hsla,

    pub on_accent: Hsla,

    pub danger: Hsla,

    pub danger_muted: Hsla,

    pub warning: Hsla,

    pub warning_muted: Hsla,

    pub success: Hsla,

    pub busy: Hsla,

    pub glyph: GlyphPalette,

    pub success_muted: Hsla,

    pub surface_raised_hover: Hsla,

    pub band: Hsla,

    pub input_bg: Hsla,

    pub selection: Hsla,

    pub cursor: Hsla,

    pub caret: Hsla,

    pub danger_strong: Hsla,

    pub code_text: Hsla,

    pub code_wash: Hsla,

    pub syntax: SyntaxPalette,

    pub diff_add: Hsla,

    pub diff_del: Hsla,

    pub diff_hunk_bg: Hsla,

    pub terminal: TerminalColors,

    pub font_sans: SharedString,

    pub font_sans_fixed: SharedString,

    pub font_mono: SharedString,

    pub font_terminal: SharedString,

    pub code_font_size: f32,
    pub terminal_font_size: f32,

    pub font_sans_fallback: SharedString,
    pub font_mono_fallback: SharedString,
}

#[derive(Debug, Clone)]
pub struct TerminalColors {
    pub background: Hsla,
    pub foreground: Hsla,
    pub selection: Hsla,
    pub ansi: [Hsla; 16],
}

impl TerminalColors {
    fn from_variant(variant: &ThemeVariant) -> Self {
        Self {
            background: model_color(variant.terminal.background),
            foreground: model_color(variant.terminal.foreground),
            selection: model_color(variant.terminal.selection),
            ansi: variant.terminal.ansi.map(model_color),
        }
    }

    fn space(appearance: Appearance) -> Self {
        let id = match appearance {
            Appearance::Dark => "space-dark",
            Appearance::Light => "space-light",
        };
        let registry = ThemeRegistry::active();
        Self::from_variant(registry.variant(id).expect("Space terminal palette exists"))
    }
}

impl Theme {
    pub const GLASS_ALPHA: f32 = if cfg!(any(target_os = "macos", target_os = "windows")) {
        0.80
    } else {
        1.0
    };

    pub const GLASS_ALPHA_LIGHT: f32 = if cfg!(any(target_os = "macos", target_os = "windows")) {
        0.80
    } else {
        1.0
    };

    pub const HEADER_HEIGHT: f32 = 44.0;

    pub const TITLEBAR_HEIGHT: f32 = 38.0;

    pub const TITLEBAR_TOP_PAD: f32 = 4.0;

    pub const STATUS_STRIP_HEIGHT: f32 = 24.0;

    pub const TRANSCRIPT_FADE_BAND: f32 = 24.0;

    pub const BUBBLE_RADIUS: f32 = 16.0;

    pub const PANEL_RADIUS: f32 = 10.0;

    pub const CONTROL_RADIUS: f32 = 6.0;

    pub const SPACE_XS: f32 = 4.0;
    pub const SPACE_SM: f32 = 8.0;
    pub const SPACE_MD: f32 = 12.0;
    pub const SPACE_LG: f32 = 16.0;

    pub const TEXT_STACK_GAP: f32 = 1.0;

    pub fn glass(&self) -> Hsla {
        if self.surface_treatment == SurfaceTreatment::Opaque {
            return self.surface;
        }
        let base = match self.appearance {
            Appearance::Dark => Self::GLASS_ALPHA,
            Appearance::Light => Self::GLASS_ALPHA_LIGHT,
        };
        self.surface
            .opacity(self.contrast_checked_glass_alpha(base))
    }

    fn contrast_checked_glass_alpha(&self, base: f32) -> f32 {
        self.contrast_checked_tint_alpha(self.surface, base, self.adverse_backdrop())
    }

    fn contrast_checked_tint_alpha(&self, tint: Hsla, base: f32, backdrop: Hsla) -> f32 {
        for step in 0..=20 {
            let alpha = base + (1.0 - base) * step as f32 / 20.0;
            let composite = flatten(tint.opacity(alpha), backdrop);
            if painted_contrast(self.text, composite) >= 4.5
                && painted_contrast(self.text_muted, composite) >= 3.0
            {
                return alpha;
            }
        }
        1.0
    }

    fn adverse_backdrop(&self) -> Hsla {
        match self.appearance {
            Appearance::Dark => grey(0xff),
            Appearance::Light => grey(0),
        }
    }

    pub fn is_glass(&self) -> bool {
        self.glass().a < 1.0
    }

    pub fn panel_bg(&self) -> Hsla {
        if self.is_glass() {
            self.bg.opacity(0.4)
        } else {
            self.bg
        }
    }

    pub fn is_frost(&self) -> bool {
        self.surface_treatment == SurfaceTreatment::Frosted
            && cfg!(any(
                target_os = "macos",
                target_os = "linux",
                target_os = "windows"
            ))
    }

    pub fn glass_hover(&self) -> Hsla {
        self.element_hover
    }

    pub fn for_popup(&self) -> Self {
        let mut popup = self.clone();
        if self.is_frost() {
            if matches!(self.appearance, Appearance::Dark) {
                popup.text_muted = self.text.opacity(0.64);
                popup.text_faint = self.text.opacity(0.48);
                return popup;
            }

            let mut primary_surface = self.clone();
            primary_surface.text_muted = self.text;
            let background = flatten(
                primary_surface.glass_overlay(),
                flatten(self.glass(), self.adverse_backdrop()),
            );

            if matches!(self.appearance, Appearance::Light)
                && painted_contrast(popup.text, background) < 4.5
            {
                for step in 1..=100 {
                    popup.text = mix(self.text, grey(0), step as f32 / 100.0);
                    if painted_contrast(popup.text, background) >= 4.5 {
                        break;
                    }
                }
            }
            for color in [
                &mut popup.text_muted,
                &mut popup.text_dim,
                &mut popup.text_faint,
            ] {
                let original = *color;
                if painted_contrast(original, background) >= 4.5 {
                    continue;
                }
                for step in 1..=100 {
                    *color = mix(original, popup.text, step as f32 / 100.0);
                    if painted_contrast(*color, background) >= 4.5 {
                        break;
                    }
                }
            }
        }
        popup
    }

    pub fn for_settings_surface(&self) -> Self {
        if matches!(self.appearance, Appearance::Dark) {
            self.clone()
        } else {
            self.for_popup()
        }
    }

    pub fn glass_overlay(&self) -> Hsla {
        if !self.is_frost() {
            return self.surface_overlay;
        }

        if matches!(self.appearance, Appearance::Light) {
            return self.surface_overlay.opacity(0.45);
        }
        self.surface_overlay
            .opacity(self.contrast_checked_tint_alpha(
                self.surface_overlay,
                0.50,
                self.adverse_backdrop(),
            ))
    }

    pub fn composer_surface_bg(&self) -> Hsla {
        if self.is_frost() && matches!(self.appearance, Appearance::Dark) {
            self.composer_sidebar_tint()
        } else {
            self.input_glass_bg()
        }
    }

    pub fn composer_surface_border(&self) -> Hsla {
        if self.is_frost() {
            match self.appearance {
                Appearance::Dark => hsla(210.0 / 360.0, 0.18, 0.78, 0.09),
                Appearance::Light => hsla(210.0 / 360.0, 0.18, 0.32, 0.10),
            }
        } else {
            self.border
        }
    }

    pub fn composer_sidebar_tint(&self) -> Hsla {
        let target = if self.is_glass() {
            flatten(self.bg.opacity(0.4), flatten(self.glass(), self.bg))
        } else {
            self.bg
        };
        let canvas = flatten(self.glass(), self.bg);
        let canvas = hsl_to_rgb(canvas.h, canvas.s, canvas.l);
        let target = hsl_to_rgb(target.h, target.s, target.l);
        let mut alpha: f32 = 0.60;
        for (base, desired) in canvas.into_iter().zip(target) {
            let needed = if desired > base {
                (desired - base) / (1.0 - base).max(f32::EPSILON)
            } else {
                (base - desired) / base.max(f32::EPSILON)
            };
            alpha = alpha.max(needed);
        }
        let rgb = std::array::from_fn::<_, 3, _>(|i| {
            ((target[i] - canvas[i] * (1.0 - alpha)) / alpha).clamp(0.0, 1.0)
        });
        let (h, s, l) = rgb_to_hsl(rgb[0], rgb[1], rgb[2]);
        hsla(h, s, l, 0.15)
    }

    pub fn input_glass_bg(&self) -> Hsla {
        let tint = flatten(self.input_bg, self.bg);
        if !self.is_frost() {
            return tint;
        }
        if matches!(self.appearance, Appearance::Light) {
            return tint.opacity(0.35);
        }
        let window = flatten(self.glass(), self.adverse_backdrop());
        self.input_bg.opacity(self.contrast_checked_tint_alpha(
            self.input_bg,
            self.input_bg.a,
            window,
        ))
    }

    pub fn card_glass_bg(&self) -> Hsla {
        if !self.is_frost() {
            return self.surface;
        }
        let window = flatten(self.glass(), self.adverse_backdrop());
        self.surface
            .opacity(self.contrast_checked_tint_alpha(self.surface, 0.40, window))
    }

    pub fn scrim(&self) -> Hsla {
        scrim_for(self.appearance, SCRIM_ALPHA_DARK)
    }

    pub fn window_background_appearance(&self) -> gpui::WindowBackgroundAppearance {
        if cfg!(target_os = "linux") {
            gpui::WindowBackgroundAppearance::Transparent
        } else if self.is_glass() {
            gpui::WindowBackgroundAppearance::Blurred
        } else {
            gpui::WindowBackgroundAppearance::Opaque
        }
    }

    pub fn dark() -> Self {
        Self::dark_with_accent(AccentColor::default())
    }

    pub fn dark_with_accent(accent_color: AccentColor) -> Self {
        let accent = accent_color.tokens(Appearance::Dark);
        Self {
            appearance: Appearance::Dark,
            variant_id: "space-dark".into(),
            family_id: "space".into(),
            accent_selection: AccentSelection::Preset(accent_color.into()),
            wallpaper_color: None,
            surface_preference: SurfacePreference::ThemeDefault,
            surface_treatment: SurfaceTreatment::Frosted,
            accent_color,
            bg: grey(6),
            surface: grey(13),
            surface_raised: neutral(0.235),
            surface_card: grey(0x0e),
            surface_dialog: grey(0x10),
            surface_overlay: grey(0x16),
            element_hover: hsla(0.0, 0.0, 0.92, 0.11),
            element_active: hsla(0.0, 0.0, 0.92, 0.16),
            border: hsla(0.0, 0.0, 1.0, 0.08),
            border_strong: hsla(0.0, 0.0, 1.0, 0.14),
            text: neutral(0.922),
            text_muted: neutral(0.708),
            text_faint: neutral(0.556),
            text_dim: grey(0x98),
            solid: neutral(0.922),
            on_solid: grey(0x0e),
            accent: accent.primary,
            accent_strong: accent.strong,
            accent_wash: accent.wash,
            on_accent: neutral(0.985),
            danger: oklch(0.704, 0.191, 22.216),
            danger_muted: oklch(0.808, 0.114, 19.571),
            warning: oklch(0.828, 0.189, 84.429),
            warning_muted: oklch(0.924, 0.12, 95.746),
            success: oklch(0.765, 0.177, 163.223),
            busy: accent.activity,
            glyph: accent.glyph,
            success_muted: oklch(0.845, 0.143, 164.978),
            surface_raised_hover: neutral(0.29),
            band: band_for(Appearance::Dark),
            input_bg: hsla(0.0, 0.0, 1.0, 0.03),
            selection: accent.selection,
            cursor: hsla(0.0, 0.0, 1.0, 0.35),
            caret: accent.caret,
            danger_strong: oklch(0.58, 0.16, 25.0),
            code_text: accent.code_text,
            code_wash: accent.code_wash,
            syntax: SyntaxPalette::for_appearance(
                Appearance::Dark,
                neutral(0.922),
                neutral(0.60),
                oklch(0.704, 0.191, 22.216),
            ),
            diff_add: oklch(0.765, 0.177, 163.223),
            diff_del: oklch(0.704, 0.191, 22.216),
            diff_hunk_bg: hsla(0.6, 0.35, 0.6, 0.05),
            terminal: TerminalColors::space(Appearance::Dark),
            font_sans: "Geist".into(),
            font_sans_fixed: "Geist".into(),
            font_mono: "Geist Mono".into(),
            font_terminal: "Geist Mono".into(),
            code_font_size: crate::typography::CODE_FONT_SIZE_DEFAULT,
            terminal_font_size: crate::typography::TERMINAL_FONT_SIZE_DEFAULT,
            font_sans_fallback: system_sans().into(),
            font_mono_fallback: system_mono().into(),
        }
    }

    pub fn light() -> Self {
        Self::light_with_accent(AccentColor::default())
    }

    pub fn light_with_accent(accent_color: AccentColor) -> Self {
        let accent = accent_color.tokens(Appearance::Light);
        Self {
            appearance: Appearance::Light,
            variant_id: "space-light".into(),
            family_id: "space".into(),
            accent_selection: AccentSelection::Preset(accent_color.into()),
            wallpaper_color: None,
            surface_preference: SurfacePreference::ThemeDefault,
            surface_treatment: SurfaceTreatment::Frosted,
            accent_color,
            bg: grey(0xff),

            surface: neutral(0.968),

            surface_raised: neutral(0.940),
            surface_card: grey(0xff),
            surface_dialog: grey(0xff),
            surface_overlay: grey(0xff),
            element_hover: hsla(0.0, 0.0, 0.10, 0.06),
            element_active: hsla(0.0, 0.0, 0.10, 0.10),
            border: hsla(0.0, 0.0, 0.0, 0.10),
            border_strong: hsla(0.0, 0.0, 0.0, 0.17),

            text: neutral(0.25),
            text_muted: neutral(0.439),

            text_faint: neutral(0.535),
            text_dim: neutral(0.50),
            solid: neutral(0.205),
            on_solid: neutral(0.985),
            accent: accent.primary,
            accent_strong: accent.strong,
            accent_wash: accent.wash,
            on_accent: neutral(0.985),
            danger: oklch(0.577, 0.245, 27.325),
            danger_muted: oklch(0.505, 0.213, 27.518),
            warning: oklch(0.555, 0.163, 48.998),
            warning_muted: oklch(0.473, 0.137, 46.201),
            success: oklch(0.596, 0.145, 163.225),
            busy: accent.activity,
            glyph: accent.glyph,
            success_muted: oklch(0.508, 0.118, 165.612),

            surface_raised_hover: neutral(0.900),

            band: band_for(Appearance::Light),
            input_bg: grey(0xff),
            selection: accent.selection,
            cursor: hsla(0.0, 0.0, 0.0, 0.55),
            caret: accent.caret,
            danger_strong: oklch(0.51, 0.20, 25.0),
            code_text: accent.code_text,
            code_wash: accent.code_wash,
            syntax: SyntaxPalette::for_appearance(
                Appearance::Light,
                neutral(0.25),
                neutral(0.48),
                oklch(0.505, 0.213, 27.518),
            ),
            diff_add: oklch(0.596, 0.145, 163.225),
            diff_del: oklch(0.577, 0.245, 27.325),
            diff_hunk_bg: hsla(0.6, 0.35, 0.35, 0.07),
            terminal: TerminalColors::space(Appearance::Light),
            font_sans: "Geist".into(),
            font_sans_fixed: "Geist".into(),
            font_mono: "Geist Mono".into(),
            font_terminal: "Geist Mono".into(),
            code_font_size: crate::typography::CODE_FONT_SIZE_DEFAULT,
            terminal_font_size: crate::typography::TERMINAL_FONT_SIZE_DEFAULT,
            font_sans_fallback: system_sans().into(),
            font_mono_fallback: system_mono().into(),
        }
    }

    pub fn for_appearance(appearance: Appearance) -> Self {
        Self::for_preferences(appearance, AccentColor::default())
    }

    pub fn for_preferences(appearance: Appearance, accent: AccentColor) -> Self {
        match appearance {
            Appearance::Dark => Self::dark_with_accent(accent),
            Appearance::Light => Self::light_with_accent(accent),
        }
    }

    fn with_font_sans(mut self, family: SharedString) -> Self {
        self.font_sans = family;
        self
    }

    fn with_font_mono(mut self, family: SharedString) -> Self {
        self.font_mono = family;
        self
    }

    fn with_font_terminal(mut self, family: SharedString) -> Self {
        self.font_terminal = family;
        self
    }

    fn with_code_font_size(mut self, size: f32) -> Self {
        self.code_font_size = size;
        self
    }

    fn with_terminal_font_size(mut self, size: f32) -> Self {
        self.terminal_font_size = size;
        self
    }

    pub fn for_selection(
        appearance: Appearance,
        variant_id: &str,
        accent_selection: AccentSelection,
        surface_preference: SurfacePreference,
    ) -> Self {
        Self::for_selection_with_wallpaper(
            appearance,
            variant_id,
            accent_selection,
            surface_preference,
            None,
        )
    }

    fn for_selection_with_wallpaper(
        appearance: Appearance,
        variant_id: &str,
        accent_selection: AccentSelection,
        surface_preference: SurfacePreference,
        wallpaper_color: Option<space_theme::Color>,
    ) -> Self {
        let registry = ThemeRegistry::active();
        let fallback_id = match appearance {
            Appearance::Dark => "space-dark",
            Appearance::Light => "space-light",
        };
        let variant = registry
            .variant(variant_id)
            .filter(|variant| model_appearance(variant.appearance) == appearance)
            .or_else(|| registry.variant(fallback_id))
            .expect("the built-in registry contains both Space appearances");
        if let Some(color) = wallpaper_color {
            let mut variant = variant.clone();
            crate::settings::wallpaper_colors::tint_variant(&mut variant, color);
            let mut theme =
                Self::from_variant(&variant, AccentSelection::ThemeDefault, surface_preference);
            theme.accent_selection = accent_selection;
            theme.wallpaper_color = Some(color);
            if theme.surface_treatment == SurfaceTreatment::Frosted {
                theme.element_hover = gpui::white().opacity(0.09);
                theme.element_active = gpui::white().opacity(0.15);
                theme.band = theme.element_hover;
            }
            theme
        } else {
            Self::from_variant(variant, accent_selection, surface_preference)
        }
    }

    pub(crate) fn from_variant(
        variant: &ThemeVariant,
        accent_selection: AccentSelection,
        surface_preference: SurfacePreference,
    ) -> Self {
        let appearance = model_appearance(variant.appearance);
        let accent_color = match accent_selection {
            AccentSelection::ThemeDefault => AccentColor::Space,
            AccentSelection::Preset(preset) => preset.into(),
        };
        let mut theme = Self::for_preferences(appearance, accent_color);
        let colors = &variant.colors;
        let accent = variant.accent_for(accent_selection);
        let text_backgrounds = [
            colors.background,
            colors.shell,
            colors.raised,
            colors.card,
            colors.dialog,
            colors.overlay,
            colors.input,
        ];
        let is_curated_builtin = ThemeRegistry::builtin()
            .variant(&variant.id)
            .is_some_and(|builtin| builtin == variant);
        let safe_text = if is_curated_builtin {
            colors.text
        } else {
            harden_model_foreground(colors.text, &text_backgrounds, 4.5, None)
        };
        let safe_text_muted = if is_curated_builtin {
            colors.text_muted
        } else {
            harden_model_foreground(colors.text_muted, &text_backgrounds, 4.5, Some(safe_text))
        };
        theme.variant_id = variant.id.clone().into();
        theme.family_id = variant.family_id.clone().into();
        theme.accent_selection = accent_selection;
        theme.surface_preference = surface_preference;
        theme.surface_treatment = surface_preference.resolve(variant.recommended_surface_treatment);
        theme.bg = model_color(colors.background);
        theme.surface = model_color(colors.shell);
        theme.surface_raised = model_color(colors.raised);
        theme.surface_card = model_color(colors.card);
        theme.surface_dialog = model_color(colors.dialog);
        theme.surface_overlay = model_color(colors.overlay);
        theme.element_hover = model_color(colors.hover);
        theme.element_active = model_color(colors.active);
        theme.border = model_color(colors.border);
        theme.border_strong = model_color(colors.border_strong);
        theme.text = model_color(safe_text);
        theme.text_muted = model_color(safe_text_muted);
        theme.text_faint = model_color(colors.text_faint);
        theme.text_dim = model_color(safe_text_muted);
        theme.solid = model_color(colors.solid);
        theme.on_solid = model_color(if is_curated_builtin {
            colors.on_solid
        } else {
            harden_model_foreground(colors.on_solid, &[colors.solid], 4.5, Some(safe_text))
        });
        theme.accent = model_color(accent.primary);
        theme.accent_strong = model_color(accent.strong);
        theme.accent_wash = model_color(accent.wash);
        theme.on_accent = model_color(accent.on);
        theme.danger = model_color(colors.danger);
        theme.danger_muted = model_color(colors.danger_muted);
        theme.warning = model_color(colors.warning);
        theme.warning_muted = model_color(colors.warning_muted);
        theme.success = model_color(colors.success);
        theme.success_muted = model_color(colors.success_muted);
        theme.busy = model_color(accent.activity);
        theme.glyph = GlyphPalette {
            light: model_color(accent.glyph[0]),
            mid: model_color(accent.glyph[1]),
            deep: model_color(accent.glyph[2]),
        };
        theme.surface_raised_hover = model_color(colors.raised);
        theme.band = model_color(colors.hover);
        theme.input_bg = model_color(colors.input);
        theme.selection = model_color(accent.selection);
        theme.cursor = model_color(colors.cursor);
        theme.caret = model_color(accent.caret);
        theme.danger_strong = model_color(colors.danger);
        theme.code_text = model_color(accent.primary);
        theme.code_wash = model_color(accent.wash);
        theme.syntax = SyntaxPalette::from_variant(variant, theme.syntax);
        theme.diff_add = model_color(colors.diff_add);
        theme.diff_del = model_color(colors.diff_delete);
        theme.diff_hunk_bg = model_color(colors.diff_hunk);
        theme.terminal = TerminalColors::from_variant(variant);
        if !is_curated_builtin {
            theme.terminal.foreground = model_color(harden_model_foreground(
                variant.terminal.foreground,
                &[variant.terminal.background],
                4.5,
                Some(safe_text),
            ));
        }
        theme
    }

    pub fn install(appearance: Appearance, cx: &mut App) {
        Self::install_preferences(appearance, AccentColor::default(), cx);
    }

    pub fn install_preferences(appearance: Appearance, accent: AccentColor, cx: &mut App) {
        let accent_changed = cx
            .try_global::<Theme>()
            .is_some_and(|theme| theme.accent_color != accent);
        set_current_appearance(appearance);
        let next = Self::for_preferences(appearance, accent)
            .with_font_sans(crate::typography::effective_family_name(cx))
            .with_font_mono(crate::typography::code_effective_family_name(cx))
            .with_font_terminal(crate::typography::terminal_effective_family_name(cx))
            .with_code_font_size(crate::typography::code_font_size(cx))
            .with_terminal_font_size(crate::typography::terminal_font_size(cx));
        sync_gpui_base_scrollbar(&next, cx);
        cx.set_global(next);

        if accent_changed {
            bump_style_generation();
        }
    }

    pub fn install_selection(
        appearance: Appearance,
        variant_id: &str,
        accent_selection: AccentSelection,
        surface_preference: SurfacePreference,
        cx: &mut App,
    ) {
        Self::install_selection_inner(
            appearance,
            variant_id,
            accent_selection,
            surface_preference,
            false,
            cx,
        );
    }

    pub fn reinstall_selection(
        appearance: Appearance,
        variant_id: &str,
        accent_selection: AccentSelection,
        surface_preference: SurfacePreference,
        cx: &mut App,
    ) {
        Self::install_selection_inner(
            appearance,
            variant_id,
            accent_selection,
            surface_preference,
            true,
            cx,
        );
    }

    fn install_selection_inner(
        appearance: Appearance,
        variant_id: &str,
        accent_selection: AccentSelection,
        surface_preference: SurfacePreference,
        force_generation: bool,
        cx: &mut App,
    ) {
        let next = Self::for_selection_with_wallpaper(
            appearance,
            variant_id,
            accent_selection,
            surface_preference,
            crate::settings::wallpaper_colors::active(cx),
        )
        .with_font_sans(crate::typography::effective_family_name(cx))
        .with_font_mono(crate::typography::code_effective_family_name(cx))
        .with_font_terminal(crate::typography::terminal_effective_family_name(cx))
        .with_code_font_size(crate::typography::code_font_size(cx))
        .with_terminal_font_size(crate::typography::terminal_font_size(cx));
        let changed = cx.try_global::<Theme>().is_some_and(|theme| {
            theme.variant_id != next.variant_id
                || theme.accent_selection != next.accent_selection
                || theme.surface_preference != next.surface_preference
                || theme.appearance != next.appearance
                || theme.wallpaper_color != next.wallpaper_color
        });
        set_current_appearance(appearance);
        sync_gpui_base_scrollbar(&next, cx);
        cx.set_global(next);
        if changed || force_generation {
            bump_style_generation();
        }
    }

    pub fn of(cx: &App) -> &Theme {
        cx.global::<Theme>()
    }

    pub fn ink(&self, alpha: f32) -> Hsla {
        ink_for(self.appearance, alpha)
    }

    pub fn hairline(&self, alpha: f32) -> Hsla {
        hairline_for(self.appearance, alpha)
    }

    pub fn wash(&self, alpha: f32) -> Hsla {
        wash_for(self.appearance, alpha)
    }
}

fn scrollbar_thumb_colors(theme: &Theme) -> (Hsla, Hsla, Hsla) {
    (
        theme.text.opacity(0.30),
        theme.text.opacity(0.42),
        theme.text.opacity(0.55),
    )
}

fn sync_gpui_base_scrollbar(theme: &Theme, cx: &mut App) {
    let (normal, hover, active) = scrollbar_thumb_colors(theme);
    gpui_base::Theme::global_mut(cx).scrollbar.styles = gpui_base::ScrollbarStyles::default()
        .thumb(|style| style.bg(normal))
        .thumb_hover(|style| style.bg(hover))
        .thumb_active(|style| style.bg(active));
}

impl Default for Theme {
    fn default() -> Self {
        Self::dark()
    }
}

impl Global for Theme {}

fn system_sans() -> &'static str {
    if cfg!(target_os = "macos") {
        "Helvetica"
    } else if cfg!(target_os = "windows") {
        "Segoe UI"
    } else {
        "DejaVu Sans"
    }
}

fn system_mono() -> &'static str {
    if cfg!(target_os = "macos") {
        "Menlo"
    } else if cfg!(target_os = "windows") {
        "Consolas"
    } else {
        "DejaVu Sans Mono"
    }
}

pub fn neutral(lightness: f32) -> Hsla {
    let [v, _, _] = oklch_to_srgb(lightness, 0.0, 0.0);
    hsla(0.0, 0.0, v, 1.0)
}

pub fn ink(alpha: f32) -> Hsla {
    ink_for(current_appearance(), alpha)
}

fn ink_for(appearance: Appearance, alpha: f32) -> Hsla {
    match appearance {
        Appearance::Dark => hsla(0.0, 0.0, 1.0, alpha),
        Appearance::Light => hsla(0.0, 0.0, 0.0, alpha * INK_FILL_SCALE),
    }
}

pub fn hairline(alpha: f32) -> Hsla {
    hairline_for(current_appearance(), alpha)
}

fn hairline_for(appearance: Appearance, alpha: f32) -> Hsla {
    match appearance {
        Appearance::Dark => hsla(0.0, 0.0, 1.0, alpha),
        Appearance::Light => hsla(0.0, 0.0, 0.0, (alpha * INK_HAIRLINE_SCALE).min(0.5)),
    }
}

pub fn wash(alpha: f32) -> Hsla {
    wash_for(current_appearance(), alpha)
}

fn wash_for(appearance: Appearance, alpha: f32) -> Hsla {
    match appearance {
        Appearance::Dark => hsla(0.0, 0.0, 0.92, alpha),
        Appearance::Light => hsla(0.0, 0.0, 0.10, alpha * INK_FILL_SCALE),
    }
}

pub const SCRIM_ALPHA_DARK: f32 = 0.60;

pub fn scrim(alpha_dark: f32) -> Hsla {
    scrim_for(current_appearance(), alpha_dark)
}

fn scrim_for(appearance: Appearance, alpha_dark: f32) -> Hsla {
    match appearance {
        Appearance::Dark => hsla(0.0, 0.0, 0.0, alpha_dark),
        Appearance::Light => hsla(0.0, 0.0, 0.0, 0.32 * (alpha_dark / SCRIM_ALPHA_DARK)),
    }
}

pub fn band() -> Hsla {
    band_for(current_appearance())
}

fn band_for(appearance: Appearance) -> Hsla {
    match appearance {
        Appearance::Dark => hsla(0.0, 0.0, 0.0, 0.16),

        Appearance::Light => hsla(0.0, 0.0, 0.0, 0.045),
    }
}

pub fn glass_selected_bg() -> Hsla {
    match current_appearance() {
        Appearance::Dark => wash(0.11),
        Appearance::Light => wash(0.06),
    }
}

pub fn user_bubble_bg() -> Hsla {
    match current_appearance() {
        Appearance::Dark => wash(0.08),
        Appearance::Light => wash(0.04),
    }
}

pub fn card_selected_bg() -> Hsla {
    match current_appearance() {
        Appearance::Dark => wash(0.11),
        Appearance::Light => wash(0.06),
    }
}

pub fn glass_selected_shadows() -> Vec<gpui::BoxShadow> {
    card_selected_shadows()
}

pub fn card_selected_shadows() -> Vec<gpui::BoxShadow> {
    let color = match current_appearance() {
        Appearance::Dark => hairline(0.09),
        Appearance::Light => hsla(0.0, 0.0, 0.0, 0.07),
    };
    vec![gpui::BoxShadow {
        color,
        offset: gpui::point(gpui::px(0.0), gpui::px(0.0)),
        blur_radius: gpui::px(0.0),
        spread_radius: gpui::px(1.0),
        inset: true,
    }]
}

pub fn grey(value: u8) -> Hsla {
    hsla(0.0, 0.0, value as f32 / 255.0, 1.0)
}

pub fn oklch(l: f32, c: f32, h_deg: f32) -> Hsla {
    let [r, g, b] = oklch_to_srgb(l, c, h_deg);
    let (h, s, l) = rgb_to_hsl(r, g, b);
    hsla(h, s, l, 1.0)
}

pub(crate) fn oklch_to_srgb(l: f32, c: f32, h_deg: f32) -> [f32; 3] {
    let h = h_deg.to_radians();
    let a = c * h.cos();
    let b = c * h.sin();

    let l_ = l + 0.396_337_78 * a + 0.215_803_76 * b;
    let m_ = l - 0.105_561_346 * a - 0.063_854_17 * b;
    let s_ = l - 0.089_484_18 * a - 1.291_485_5 * b;
    let (l3, m3, s3) = (l_ * l_ * l_, m_ * m_ * m_, s_ * s_ * s_);

    let r = 4.076_741_7 * l3 - 3.307_711_6 * m3 + 0.230_969_93 * s3;
    let g = -1.268_438 * l3 + 2.609_757_4 * m3 - 0.341_319_4 * s3;
    let b = -0.004_196_086_3 * l3 - 0.703_418_6 * m3 + 1.707_614_7 * s3;

    [gamma_encode(r), gamma_encode(g), gamma_encode(b)]
}

fn gamma_encode(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    if x <= 0.003_130_8 {
        12.92 * x
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    }
}

pub(crate) fn rgb_to_hsl(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    let delta = max - min;
    if delta < f32::EPSILON {
        return (0.0, 0.0, l);
    }
    let s = if l > 0.5 {
        delta / (2.0 - max - min)
    } else {
        delta / (max + min)
    };
    let h = if (max - r).abs() < f32::EPSILON {
        ((g - b) / delta).rem_euclid(6.0)
    } else if (max - g).abs() < f32::EPSILON {
        (b - r) / delta + 2.0
    } else {
        (r - g) / delta + 4.0
    } / 6.0;
    (h, s, l)
}

pub(crate) fn hsl_to_rgb(h: f32, s: f32, l: f32) -> [f32; 3] {
    if s <= f32::EPSILON {
        return [l, l, l];
    }
    let q = if l < 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let p = 2.0 * l - q;
    let hue = |mut t: f32| {
        t = t.rem_euclid(1.0);
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    [hue(h + 1.0 / 3.0), hue(h), hue(h - 1.0 / 3.0)]
}

pub fn relative_luminance(color: Hsla) -> f32 {
    let lin = |c: f32| {
        if c <= 0.040_45 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    let [r, g, b] = hsl_to_rgb(color.h, color.s, color.l);
    0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
}

pub fn contrast_ratio(a: Hsla, b: Hsla) -> f32 {
    let (la, lb) = (relative_luminance(a), relative_luminance(b));
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

fn painted_contrast(foreground: Hsla, background: Hsla) -> f32 {
    contrast_ratio(flatten(foreground, background), background)
}

pub fn flatten(fg: Hsla, bg: Hsla) -> Hsla {
    let a = fg.a.clamp(0.0, 1.0);
    let [fr, fg_, fb] = hsl_to_rgb(fg.h, fg.s, fg.l);
    let [br, bg_, bb] = hsl_to_rgb(bg.h, bg.s, bg.l);
    let (h, s, l) = rgb_to_hsl(
        fr * a + br * (1.0 - a),
        fg_ * a + bg_ * (1.0 - a),
        fb * a + bb * (1.0 - a),
    );
    hsla(h, s, l, 1.0)
}

pub fn composer_surface_border(theme: &Theme) -> Hsla {
    if theme.is_frost() {
        match theme.appearance {
            Appearance::Dark => hsla(210.0 / 360.0, 0.18, 0.78, 0.09),
            Appearance::Light => hsla(210.0 / 360.0, 0.18, 0.32, 0.10),
        }
    } else {
        theme.border
    }
}

pub fn mix(a: Hsla, b: Hsla, t: f32) -> Hsla {
    let t = t.clamp(0.0, 1.0);
    let lerp = |x: f32, y: f32| x + (y - x) * t;

    hsla(
        lerp(a.h, b.h),
        lerp(a.s, b.s),
        lerp(a.l, b.l),
        lerp(a.a, b.a),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn srgb_u8(c: [f32; 3]) -> [u8; 3] {
        [
            (c[0] * 255.0).round() as u8,
            (c[1] * 255.0).round() as u8,
            (c[2] * 255.0).round() as u8,
        ]
    }

    #[test]
    fn neutral_950_is_0a0a0a() {
        let rgb = srgb_u8(oklch_to_srgb(0.145, 0.0, 0.0));
        assert_eq!(rgb, [10, 10, 10]);
    }

    #[test]
    fn scrollbar_thumbs_follow_the_active_appearance() {
        let dark = scrollbar_thumb_colors(&Theme::dark());
        let light = scrollbar_thumb_colors(&Theme::light());

        assert!(dark.0.l > Theme::dark().bg.l);
        assert!(light.0.l < Theme::light().bg.l);
        assert_eq!([dark.0.a, dark.1.a, dark.2.a], [0.30, 0.42, 0.55]);
        assert_eq!([light.0.a, light.1.a, light.2.a], [0.30, 0.42, 0.55]);
    }

    #[test]
    fn oklch_accents_match_reference() {
        assert_eq!(
            srgb_u8(oklch_to_srgb(0.673, 0.182, 276.935)),
            [124, 134, 255]
        );
        assert_eq!(
            srgb_u8(oklch_to_srgb(0.704, 0.191, 22.216)),
            [255, 100, 103]
        );
        assert_eq!(srgb_u8(oklch_to_srgb(0.828, 0.189, 84.429)), [255, 185, 0]);
    }

    #[test]
    fn hsl_roundtrips_through_rgb() {
        for c in [
            Theme::dark().accent,
            Theme::dark().warning,
            Theme::light().accent,
            Theme::light().danger,
            neutral(0.556),
        ] {
            let [r, g, b] = hsl_to_rgb(c.h, c.s, c.l);
            let (h, s, l) = rgb_to_hsl(r, g, b);
            assert!((l - c.l).abs() < 1e-3, "lightness drift for {c:?}");
            assert!((s - c.s).abs() < 1e-3, "saturation drift for {c:?}");
            if c.s > 1e-3 {
                assert!((h - c.h).abs() < 1e-3, "hue drift for {c:?}");
            }
        }
    }

    #[test]
    fn contrast_ratio_hits_known_anchors() {
        let white = grey(0xff);
        let black = grey(0x00);
        assert!((contrast_ratio(white, black) - 21.0).abs() < 0.01);
        assert!((contrast_ratio(white, white) - 1.0).abs() < 0.01);

        assert!((contrast_ratio(black, white) - contrast_ratio(white, black)).abs() < 1e-4);
    }

    #[test]
    fn space_accent_is_the_exact_upstream_default() {
        let dark = Theme::dark();
        let light = Theme::light();
        assert_eq!(dark.accent_color, AccentColor::Space);
        assert_eq!(dark.accent, oklch(0.673, 0.182, 276.935));
        assert_eq!(dark.accent_strong, oklch(0.585, 0.233, 277.117));
        assert_eq!(dark.code_text, dark.accent);
        assert_eq!(dark.busy, dark.accent);
        assert_eq!(dark.glyph.mid, dark.accent);
        assert_eq!(dark.caret, dark.accent);
        assert_eq!(light.accent, oklch(0.511, 0.262, 276.966));
        assert_eq!(light.accent_strong, oklch(0.511, 0.262, 276.966));
        assert_eq!(light.code_text, light.accent);
        assert_eq!(light.busy, light.accent);
        assert_eq!(light.glyph.mid, light.accent);
        assert_eq!(light.caret, light.accent);
    }

    #[test]
    fn wallpaper_glass_interactions_lift_toward_white_in_both_appearances() {
        for (appearance, id) in [
            (Appearance::Dark, "space-dark"),
            (Appearance::Light, "space-light"),
        ] {
            let theme = Theme::for_selection_with_wallpaper(
                appearance,
                id,
                AccentSelection::ThemeDefault,
                SurfacePreference::Frosted,
                Some(ModelColor::rgb(20, 60, 140)),
            );
            for wash in [theme.element_hover, theme.element_active] {
                assert_eq!(wash.l, 1.0);
                assert_eq!(wash.s, 0.0);
                assert!(wash.a > 0.0 && wash.a < 1.0);
            }
        }
    }

    #[test]
    fn wallpaper_colours_keep_text_readable_in_light_and_dark_modes() {
        for (appearance, id) in [
            (Appearance::Dark, "space-dark"),
            (Appearance::Light, "space-light"),
        ] {
            for color in [
                ModelColor::BLACK,
                ModelColor::WHITE,
                ModelColor::rgb(255, 220, 20),
                ModelColor::rgb(10, 40, 240),
            ] {
                let theme = Theme::for_selection_with_wallpaper(
                    appearance,
                    id,
                    AccentSelection::ThemeDefault,
                    SurfacePreference::Opaque,
                    Some(color),
                );
                for background in [
                    theme.bg,
                    theme.surface,
                    theme.surface_raised,
                    theme.surface_card,
                    theme.surface_dialog,
                    theme.input_bg,
                ] {
                    assert!(contrast_ratio(theme.text, background) >= 4.49);
                    assert!(contrast_ratio(theme.text_muted, background) >= 4.49);
                }
            }
        }
    }

    #[test]
    fn previous_preview_accent_names_migrate_without_resetting_settings() {
        for old_default in ["violet", "indigo", "red", "purple"] {
            assert_eq!(
                serde_json::from_str::<AccentColor>(&format!(r#""{old_default}""#)).unwrap(),
                AccentColor::Space
            );
        }
        assert_eq!(
            serde_json::from_str::<AccentColor>(r#""teal""#).unwrap(),
            AccentColor::Cyan
        );
    }

    #[test]
    fn theme_recommendation_and_surface_override_resolve_independently() {
        let ruby = Theme::for_selection(
            Appearance::Dark,
            "ruby-dark",
            AccentSelection::ThemeDefault,
            SurfacePreference::ThemeDefault,
        );
        assert_eq!(ruby.variant_id, "ruby-dark");
        assert_eq!(ruby.busy, ruby.accent);
        assert_eq!(ruby.glyph.mid, ruby.accent);

        let frosted = Theme::for_selection(
            Appearance::Dark,
            "ruby-dark",
            AccentSelection::ThemeDefault,
            SurfacePreference::Frosted,
        );
        assert_eq!(frosted.variant_id, ruby.variant_id);
        assert_eq!(frosted.accent, ruby.accent);
        assert_eq!(frosted.surface_treatment, SurfaceTreatment::Frosted);
        assert_eq!(frosted.glass().h, frosted.surface.h);
        assert_eq!(frosted.glass().s, frosted.surface.s);
        assert_eq!(frosted.glass().l, frosted.surface.l);
        #[cfg(target_os = "windows")]
        {
            assert!(frosted.is_glass());
            assert_eq!(
                frosted.window_background_appearance(),
                gpui::WindowBackgroundAppearance::Blurred
            );
            assert!(frosted.is_frost());
        }

        let opaque_space = Theme::for_selection(
            Appearance::Dark,
            "space-dark",
            AccentSelection::ThemeDefault,
            SurfacePreference::Opaque,
        );
        assert_eq!(opaque_space.surface_treatment, SurfaceTreatment::Opaque);
        assert_eq!(opaque_space.glass(), opaque_space.surface);
    }

    #[test]
    fn forced_frost_preserves_shell_text_contrast_for_every_builtin() {
        let registry = ThemeRegistry::builtin();
        for variant in registry.families.iter().flat_map(|family| &family.variants) {
            let appearance = model_appearance(variant.appearance);
            let theme = Theme::from_variant(
                variant,
                AccentSelection::ThemeDefault,
                SurfacePreference::Frosted,
            );
            let adverse_backdrop = match appearance {
                Appearance::Dark => grey(0xff),
                Appearance::Light => grey(0),
            };
            let composite = flatten(theme.glass(), adverse_backdrop);
            assert!(
                painted_contrast(theme.text, composite) >= 4.5,
                "{} primary shell text",
                variant.id
            );
            assert!(
                painted_contrast(theme.text_muted, composite) >= 3.0,
                "{} muted shell text",
                variant.id
            );
            for (surface_name, surface) in [
                (
                    "floating overlay",
                    flatten(theme.glass_overlay(), composite),
                ),
                ("settings card", flatten(theme.card_glass_bg(), composite)),
                ("input", flatten(theme.input_glass_bg(), composite)),
            ] {
                assert!(
                    painted_contrast(theme.text, surface) >= 4.5,
                    "{} primary text on {surface_name}",
                    variant.id
                );
                assert!(
                    painted_contrast(theme.text_muted, surface) >= 3.0,
                    "{} muted text on {surface_name}",
                    variant.id
                );
            }
        }
    }

    #[test]
    fn runtime_hardening_protects_native_custom_theme_edits() {
        let mut variant = ThemeRegistry::builtin()
            .variant("space-dark")
            .unwrap()
            .clone();
        variant.colors.text = variant.colors.background;
        variant.colors.text_muted = variant.colors.background;
        variant.colors.on_solid = variant.colors.solid;
        variant.terminal.foreground = variant.terminal.background;

        let theme = Theme::from_variant(
            &variant,
            AccentSelection::ThemeDefault,
            SurfacePreference::Opaque,
        );
        assert!(painted_contrast(theme.text, theme.bg) >= 4.5);
        assert!(painted_contrast(theme.text_muted, theme.bg) >= 4.5);
        assert!(painted_contrast(theme.on_solid, theme.solid) >= 4.5);
        assert!(painted_contrast(theme.terminal.foreground, theme.terminal.background) >= 4.5);
    }

    #[test]
    fn runtime_hardening_leaves_curated_builtin_text_unchanged() {
        for variant in ThemeRegistry::builtin()
            .families
            .iter()
            .flat_map(|family| &family.variants)
        {
            let theme = Theme::from_variant(
                variant,
                AccentSelection::ThemeDefault,
                SurfacePreference::Opaque,
            );
            assert_eq!(
                theme.text,
                model_color(variant.colors.text),
                "{} text",
                variant.id
            );
            assert_eq!(
                theme.text_muted,
                model_color(variant.colors.text_muted),
                "{} muted text",
                variant.id
            );
        }
    }

    #[test]
    fn every_accent_is_one_coherent_color_identity() {
        let default_dark = Theme::dark();
        let default_light = Theme::light();
        for accent in AccentColor::ALL {
            for (theme, baseline) in [
                (Theme::dark_with_accent(accent), &default_dark),
                (Theme::light_with_accent(accent), &default_light),
            ] {
                assert_eq!(theme.accent_color, accent);
                for (surface_name, surface) in [
                    ("content", theme.bg),
                    ("shell", theme.surface),
                    ("card", theme.surface_card),
                ] {
                    assert!(
                        contrast_ratio(theme.accent, surface) >= 4.5,
                        "{} {:?} accent is only {:.2}:1 on the {surface_name} surface",
                        accent.label(),
                        theme.appearance,
                        contrast_ratio(theme.accent, surface)
                    );
                }
                assert!(
                    contrast_ratio(theme.on_accent, theme.accent_strong) >= 4.0,
                    "{} {:?} solid is only {:.2}:1 against its label",
                    accent.label(),
                    theme.appearance,
                    contrast_ratio(theme.on_accent, theme.accent_strong)
                );
                assert!(contrast_ratio(theme.code_text, theme.bg) >= 4.5);
                assert!(contrast_ratio(theme.busy, theme.bg) >= 3.0);
                assert_eq!(theme.code_text, theme.accent);
                assert_eq!(theme.busy, theme.accent);
                assert_eq!(theme.glyph.mid, theme.accent);
                assert_ne!(theme.glyph.light, theme.glyph.mid);
                assert_ne!(theme.glyph.deep, theme.glyph.mid);
                assert_eq!(theme.caret, theme.accent);
                assert_eq!(
                    theme.selection,
                    theme.accent.opacity(if theme.appearance.is_dark() {
                        0.35
                    } else {
                        0.24
                    })
                );
                assert!(hue_distance(theme.accent.h, theme.accent_strong.h) <= 0.04);

                assert_eq!(theme.danger, baseline.danger);
                assert_eq!(theme.warning, baseline.warning);
                assert_eq!(theme.success, baseline.success);
                assert_eq!(theme.diff_add, baseline.diff_add);
                assert_eq!(theme.diff_del, baseline.diff_del);
                if accent != AccentColor::Space {
                    assert_ne!(theme.code_text, baseline.code_text);
                    assert_ne!(theme.busy, baseline.busy);
                    assert_ne!(theme.selection, baseline.selection);
                }
                assert_eq!(theme.syntax.keyword, baseline.syntax.keyword);
                assert_eq!(theme.syntax.string, baseline.syntax.string);
                assert_eq!(theme.syntax.number, baseline.syntax.number);
            }
        }
    }

    fn hue_distance(a: f32, b: f32) -> f32 {
        let distance = (a - b).abs();
        distance.min(1.0 - distance)
    }

    #[test]
    fn every_settings_swatch_has_a_distinct_primary() {
        let previews = AccentColor::ALL.map(|accent| {
            let theme = Theme::dark_with_accent(accent);
            (accent, theme.accent)
        });
        for (index, (accent, color)) in previews.iter().enumerate() {
            for (other_accent, other_color) in previews.iter().skip(index + 1) {
                assert_ne!(
                    color,
                    other_color,
                    "{} and {} share the same primary",
                    accent.label(),
                    other_accent.label()
                );
            }
        }
    }

    #[test]
    fn text_contrast_is_paired_across_appearances() {
        let (d, l) = (Theme::dark(), Theme::light());
        for (name, dark_fg, light_fg) in [
            ("text", d.text, l.text),
            ("text_muted", d.text_muted, l.text_muted),
            ("text_faint", d.text_faint, l.text_faint),
        ] {
            let dr = contrast_ratio(dark_fg, d.bg);
            let lr = contrast_ratio(light_fg, l.bg);
            assert!(
                (dr - lr).abs() < 1.0,
                "{name}: dark {dr:.2}:1 vs light {lr:.2}:1 — not a matched pair"
            );
        }
    }

    #[test]
    fn text_tones_clear_wcag_aa() {
        for t in [Theme::dark(), Theme::light()] {
            for (name, fg, floor) in [
                ("text", t.text, 4.5),
                ("text_muted", t.text_muted, 4.5),
                ("text_dim", t.text_dim, 4.5),
                ("text_faint", t.text_faint, 4.1),
            ] {
                let on_bg = contrast_ratio(fg, t.bg);
                let on_surface = contrast_ratio(fg, t.surface);
                assert!(
                    on_bg >= floor,
                    "{:?} {name} on bg is {on_bg:.2}:1, below {floor}",
                    t.appearance
                );
                assert!(
                    on_surface >= floor,
                    "{:?} {name} on surface is {on_surface:.2}:1, below {floor}",
                    t.appearance
                );
            }
        }
    }

    #[test]
    fn accents_clear_contrast_on_their_background() {
        let l = Theme::light();
        assert!(
            contrast_ratio(l.accent, l.bg) >= 4.5,
            "light accent {:.2}:1",
            contrast_ratio(l.accent, l.bg)
        );
        assert!(
            contrast_ratio(l.danger, l.bg) >= 4.0,
            "light danger {:.2}:1",
            contrast_ratio(l.danger, l.bg)
        );
        for c in [l.warning, l.success, l.busy] {
            assert!(
                contrast_ratio(c, l.bg) >= 3.0,
                "light status color {:.2}:1 — below the 3:1 non-text floor",
                contrast_ratio(c, l.bg)
            );
        }

        let d = Theme::dark();
        assert!(
            contrast_ratio(d.warning, l.bg) < 3.0,
            "dark amber-400 unexpectedly passes on white; the invert-is-wrong \
             premise needs rechecking"
        );
    }

    #[test]
    fn code_and_syntax_tones_are_readable() {
        for t in [Theme::dark(), Theme::light()] {
            for (name, fg) in [
                ("code_text", t.code_text),
                ("syntax_keyword", t.syntax.keyword),
                ("syntax_string", t.syntax.string),
                ("syntax_number", t.syntax.number),
            ] {
                let r = contrast_ratio(fg, t.bg);
                assert!(r >= 4.5, "{:?} {name} is {r:.2}:1 on bg", t.appearance);
            }

            for (name, fg) in [("diff_add", t.diff_add), ("diff_del", t.diff_del)] {
                let r = contrast_ratio(fg, t.bg);
                assert!(r >= 3.0, "{:?} {name} is {r:.2}:1 on bg", t.appearance);
            }
        }
    }

    #[test]
    fn syntax_palette_resolves_every_kind_on_code_and_diff_backgrounds() {
        let kinds = [
            HighlightKind::Comment,
            HighlightKind::Keyword,
            HighlightKind::String,
            HighlightKind::StringSpecial,
            HighlightKind::Escape,
            HighlightKind::Number,
            HighlightKind::Boolean,
            HighlightKind::Type,
            HighlightKind::TypeBuiltin,
            HighlightKind::Constructor,
            HighlightKind::Function,
            HighlightKind::FunctionBuiltin,
            HighlightKind::Macro,
            HighlightKind::Property,
            HighlightKind::Constant,
            HighlightKind::Variable,
            HighlightKind::VariableSpecial,
            HighlightKind::Parameter,
            HighlightKind::Operator,
            HighlightKind::Punctuation,
            HighlightKind::Tag,
            HighlightKind::Attribute,
            HighlightKind::Label,
            HighlightKind::MarkupHeading,
            HighlightKind::MarkupRaw,
            HighlightKind::MarkupLink,
            HighlightKind::MarkupReference,
            HighlightKind::MarkupEmphasis,
            HighlightKind::MarkupStrong,
            HighlightKind::Embedded,
            HighlightKind::Invalid,
        ];
        for accent in AccentColor::ALL {
            for theme in [
                Theme::dark_with_accent(accent),
                Theme::light_with_accent(accent),
            ] {
                let add_bg = flatten(theme.diff_add.opacity(0.055), theme.bg);
                let del_bg = flatten(theme.diff_del.opacity(0.055), theme.bg);
                for kind in kinds {
                    let color = theme.syntax.color(kind);
                    let floor = if matches!(
                        kind,
                        HighlightKind::Comment
                            | HighlightKind::Operator
                            | HighlightKind::Punctuation
                            | HighlightKind::Embedded
                    ) {
                        3.0
                    } else {
                        4.5
                    };
                    for (name, background) in [("code", theme.bg), ("add", add_bg), ("del", del_bg)]
                    {
                        let ratio = contrast_ratio(color, background);
                        assert!(
                            ratio >= floor,
                            "{} {:?} {kind:?} is {ratio:.2}:1 on {name}",
                            accent.label(),
                            theme.appearance
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn caret_is_findable_on_its_background() {
        for t in [Theme::dark(), Theme::light()] {
            let r = contrast_ratio(t.caret, t.bg);
            assert!(r >= 3.0, "{:?} caret is {r:.2}:1 on bg", t.appearance);
        }
    }

    #[test]
    fn solid_button_is_legible_in_both_appearances() {
        for t in [Theme::dark(), Theme::light()] {
            let r = contrast_ratio(t.on_solid, t.solid);
            assert!(r >= 7.0, "{:?} solid button {r:.2}:1", t.appearance);
            let a = contrast_ratio(t.on_accent, t.accent_strong);
            assert!(a >= 4.0, "{:?} accent button {a:.2}:1", t.appearance);
        }
    }

    #[test]
    fn surfaces_are_separated_in_both_appearances() {
        let d = Theme::dark();
        assert!(d.bg.l < d.surface.l, "dark: chrome sits above content");
        assert!(d.surface.l < d.surface_raised.l, "dark: raised is lighter");

        let l = Theme::light();
        assert!(
            l.surface.l < l.bg.l,
            "light: chrome recedes *below* the content plane"
        );
        assert!(
            (l.bg.l - l.surface.l) > 0.015,
            "light: sidebar must be visibly separated from the panel"
        );

        assert!(contrast_ratio(flatten(l.border, l.bg), l.bg) > 1.15);
    }

    #[test]
    fn dark_elevation_ladder_is_strictly_ordered() {
        let d = Theme::dark();
        let ladder = [
            ("bg", d.bg),
            ("surface_card", d.surface_card),
            ("surface_dialog", d.surface_dialog),
            ("surface_overlay", d.surface_overlay),
            ("surface_raised", d.surface_raised),
        ];
        for pair in ladder.windows(2) {
            let ((lower, lo), (upper, hi)) = (pair[0], pair[1]);
            assert!(
                lo.l < hi.l,
                "dark: {upper} ({:.4}) must sit above {lower} ({:.4})",
                hi.l,
                lo.l
            );
        }
    }

    #[test]
    fn light_elevation_is_flat_white_and_leans_on_borders() {
        let l = Theme::light();
        for (name, c) in [
            ("surface_card", l.surface_card),
            ("surface_dialog", l.surface_dialog),
            ("surface_overlay", l.surface_overlay),
        ] {
            assert_eq!(c.l, 1.0, "light {name} should be white");
        }

        assert!(contrast_ratio(flatten(l.border, l.bg), l.bg) > 1.15);
    }

    #[test]
    fn bare_plates_are_visible_against_their_panel() {
        for t in [Theme::dark(), Theme::light()] {
            let delta = (t.surface_raised.l - t.bg.l).abs();
            assert!(
                delta > 0.03,
                "{:?} surface_raised ({:.3}) is only {delta:.3} from bg ({:.3}) — \
                 a plate with no border needs lightness to read",
                t.appearance,
                t.surface_raised.l,
                t.bg.l
            );

            let hover_delta = (t.surface_raised_hover.l - t.surface_raised.l).abs();
            assert!(
                hover_delta > 0.02,
                "{:?} raised-plate hover moves only {hover_delta:.3}",
                t.appearance
            );
        }
    }

    #[test]
    fn neutrals_are_achromatic() {
        for t in [Theme::dark(), Theme::light()] {
            for c in [
                t.bg,
                t.surface,
                t.surface_raised,
                t.text,
                t.text_muted,
                t.text_faint,
                t.solid,
                t.on_solid,
            ] {
                assert_eq!(c.s, 0.0, "{:?} neutral has chroma", t.appearance);
                assert_eq!(c.a, 1.0, "{:?} neutral is translucent", t.appearance);
            }
        }
    }

    #[test]
    fn hairlines_and_washes_flip_tone_with_appearance() {
        let _guard = lock_appearance();
        set_current_appearance(Appearance::Dark);
        assert_eq!(hairline(0.1).l, 1.0, "dark hairlines are white");
        assert_eq!(ink(0.1).l, 1.0, "dark fills are white");
        assert_eq!(ink(0.1).a, 0.1, "dark alphas pass through untouched");
        assert_eq!(wash(0.14).l, 0.92, "dark washes are soft-white");

        set_current_appearance(Appearance::Light);
        assert_eq!(hairline(0.1).l, 0.0, "light hairlines are black");
        assert_eq!(ink(0.1).l, 0.0, "light fills are black");
        assert_eq!(wash(0.14).l, 0.10, "light washes are soft-black");

        assert_eq!(ink(0.10).a, 0.10, "light fills keep their alpha");
        assert!(hairline(0.10).a > 0.10, "light hairlines strengthen");
        assert!(hairline(0.60).a <= 0.5, "hairline alpha is capped");

        set_current_appearance(Appearance::Dark);
    }

    #[test]
    fn hover_wash_is_visible_on_its_surface() {
        let _guard = lock_appearance();
        for (appearance, theme) in [
            (Appearance::Dark, Theme::dark()),
            (Appearance::Light, Theme::light()),
        ] {
            set_current_appearance(appearance);
            let hovered = flatten(wash(0.14), theme.surface);
            let delta = (hovered.l - theme.surface.l).abs();
            assert!(
                delta > 0.02,
                "{appearance:?} hover wash shifts lightness by only {delta:.4}"
            );
        }
        set_current_appearance(Appearance::Dark);
    }

    #[test]
    fn faintest_fills_survive_in_both_appearances() {
        let _guard = lock_appearance();
        for (appearance, theme) in [
            (Appearance::Dark, Theme::dark()),
            (Appearance::Light, Theme::light()),
        ] {
            set_current_appearance(appearance);
            for alpha in [0.03, 0.05] {
                let plate = flatten(ink(alpha), theme.bg);
                let delta = (plate.l - theme.bg.l).abs();
                assert!(
                    delta >= 0.02,
                    "{appearance:?} ink({alpha}) shifts its background by only \
                     {delta:.4} — the fill is invisible"
                );
            }
        }
        set_current_appearance(Appearance::Dark);
    }

    #[test]
    fn both_appearances_stay_frosted_and_light_runs_heavier() {
        if Theme::GLASS_ALPHA < 1.0 {
            let (dark, light) = (Theme::dark(), Theme::light());
            assert!(dark.glass().a < 1.0, "dark keeps its translucent frost");
            assert!(light.glass().a < 1.0, "light is glass-forward like dark");
            assert!(
                light.glass().a > dark.glass().a - f32::EPSILON,
                "a light tint dominates the blur less, so it must not run looser than dark"
            );
            assert!(dark.is_frost());
            assert!(light.is_frost());
            assert!(dark.glass_overlay().a < 1.0);
            assert!(light.glass_overlay().a < 1.0);
            assert_eq!(light.glass_overlay().a, 0.45);
            assert_eq!(light.input_glass_bg().a, 0.35);
            assert_eq!(crate::popover::surface_bg(&dark).a, 0.15);
            assert_eq!(dark.for_popup().text_muted, dark.text.opacity(0.64));
            assert_eq!(dark.for_popup().text_faint, dark.text.opacity(0.48));
        } else {
            assert_eq!(Theme::light().glass().a, 1.0);
            assert_eq!(Theme::dark().glass().a, 1.0);
        }
    }

    #[test]
    fn input_plate_never_reads_as_recessed() {
        for t in [Theme::dark(), Theme::light()] {
            let plate = flatten(t.input_bg, t.bg);
            assert!(
                plate.l >= t.bg.l,
                "{:?} input plate ({:.3}) is darker than its panel ({:.3}) — \
                 that reads as recessed, not raised",
                t.appearance,
                plate.l,
                t.bg.l
            );
        }
    }

    #[test]
    fn card_selection_paints_nothing_behind_its_row() {
        let _guard = lock_appearance();
        for appearance in [Appearance::Dark, Appearance::Light] {
            set_current_appearance(appearance);
            for shadow in card_selected_shadows() {
                assert!(
                    shadow.inset,
                    "{appearance:?}: card selection may only paint inset edges"
                );
            }
        }
        set_current_appearance(Appearance::Dark);
    }

    #[test]
    fn glass_selection_is_edge_only_and_subtle() {
        let _guard = lock_appearance();
        for appearance in [Appearance::Dark, Appearance::Light] {
            set_current_appearance(appearance);
            let shadows = glass_selected_shadows();
            assert!(
                shadows.iter().all(|s| s.inset),
                "{appearance:?}: glass selection may only paint inset edges"
            );
            let ring = shadows.iter().find(|s| s.inset).expect("selection ring");
            assert!(
                ring.color.a <= 0.09,
                "{appearance:?}: ring at {:.2} alpha frames the chip instead of defining it",
                ring.color.a
            );
        }
        set_current_appearance(Appearance::Dark);
    }

    #[test]
    fn appearance_mirror_tracks_installed_theme() {
        let _guard = lock_appearance();
        set_current_appearance(Appearance::Light);
        assert_eq!(current_appearance(), Appearance::Light);
        set_current_appearance(Appearance::Dark);
        assert_eq!(current_appearance(), Appearance::Dark);
    }

    #[test]
    fn appearance_rebuild_preserves_selected_ui_family() {
        for appearance in [Appearance::Dark, Appearance::Light] {
            let theme = Theme::for_appearance(appearance).with_font_sans("Inter".into());
            assert_eq!(theme.font_sans.as_ref(), "Inter");
            assert_eq!(theme.font_sans_fixed.as_ref(), "Geist");
            assert_eq!(theme.font_mono.as_ref(), "Geist Mono");
        }
    }

    #[test]
    fn window_appearance_maps_onto_ours() {
        use gpui::WindowAppearance as W;
        assert_eq!(Appearance::from_window(W::Light), Appearance::Light);
        assert_eq!(Appearance::from_window(W::VibrantLight), Appearance::Light);
        assert_eq!(Appearance::from_window(W::Dark), Appearance::Dark);
        assert_eq!(Appearance::from_window(W::VibrantDark), Appearance::Dark);
    }

    #[test]
    fn scrim_is_black_but_lighter_in_light_mode() {
        let (d, l) = (Theme::dark(), Theme::light());
        assert_eq!(d.scrim().l, 0.0);
        assert_eq!(l.scrim().l, 0.0);
        assert!(l.scrim().a < d.scrim().a);
    }

    #[test]
    fn mix_endpoints_and_midpoint() {
        let a = hsla(0.0, 0.0, 0.0, 1.0);
        let b = hsla(0.5, 1.0, 1.0, 0.0);
        assert_eq!(mix(a, b, 0.0), a);
        assert_eq!(mix(a, b, 1.0), b);
        let mid = mix(a, b, 0.5);
        assert!((mid.l - 0.5).abs() < 1e-6 && (mid.a - 0.5).abs() < 1e-6);

        assert_eq!(mix(a, b, 2.0), b);
    }

    #[test]
    fn light_frost_keeps_backdrop_visible_across_builtin_themes() {
        let registry = ThemeRegistry::builtin();
        for variant in registry.families.iter().flat_map(|family| &family.variants) {
            let theme = Theme::from_variant(
                variant,
                AccentSelection::ThemeDefault,
                SurfacePreference::Frosted,
            );
            if !theme.is_frost() {
                continue;
            }
            let popup = theme.for_popup();
            if matches!(theme.appearance, Appearance::Light) {
                assert_eq!(crate::popover::surface_bg(&theme).a, 0.45);
                assert_eq!(crate::popover::surface_bg(&popup).a, 0.45);
                assert_eq!(theme.input_glass_bg().a, 0.35);
            } else {
                assert_eq!(crate::popover::surface_bg(&theme).a, 0.15);
                assert_eq!(crate::popover::surface_bg(&popup).a, 0.15);
            }

            let canvas = flatten(theme.glass(), theme.bg);
            let floating = flatten(crate::popover::surface_bg(&popup), canvas);
            assert!(
                painted_contrast(popup.text, floating) >= 4.5,
                "{} primary popup text on app canvas",
                variant.id
            );
            let input = flatten(theme.input_glass_bg(), canvas);
            assert!(
                painted_contrast(theme.text, input) >= 4.5,
                "{} input text on app canvas",
                variant.id
            );
        }
    }

    #[test]
    fn opaque_floating_surfaces_keep_their_existing_fill_and_text() {
        for mut theme in [Theme::dark(), Theme::light()] {
            theme.surface_treatment = SurfaceTreatment::Opaque;
            assert_eq!(crate::popover::surface_bg(&theme), theme.input_glass_bg());
            assert_eq!(crate::popover::surface_bg(&theme).a, 1.0);
            assert_eq!(theme.for_popup().text_muted, theme.text_muted);
            assert_eq!(theme.for_popup().text_faint, theme.text_faint);
        }
    }

    #[test]
    fn custom_light_popup_text_is_readable_and_preparation_is_idempotent() {
        let mut variant = ThemeRegistry::builtin()
            .variant("space-light")
            .unwrap()
            .clone();
        variant.id = "custom-light".to_owned();
        variant.colors.text_muted = variant.colors.background;
        variant.colors.text_faint = variant.colors.background;
        let theme = Theme::from_variant(
            &variant,
            AccentSelection::ThemeDefault,
            SurfacePreference::Frosted,
        );
        let popup = theme.for_popup();
        let nested = popup.for_popup();
        assert_eq!(popup.text_muted, nested.text_muted);
        assert_eq!(popup.text_faint, nested.text_faint);
        assert_eq!(
            crate::popover::surface_bg(&popup),
            crate::popover::surface_bg(&nested)
        );
        for level in [0, 32, 64, 128, 192, 255] {
            let canvas = flatten(theme.glass(), grey(level));
            let surface = flatten(crate::popover::surface_bg(&popup), canvas);
            for color in [popup.text, popup.text_muted, popup.text_faint] {
                assert!(
                    painted_contrast(color, surface) >= 4.5,
                    "custom light popup text"
                );
            }
        }
    }

    #[test]
    fn layout_numbers_match_space() {
        assert_eq!(Theme::HEADER_HEIGHT, 44.0);
        assert_eq!(Theme::STATUS_STRIP_HEIGHT, 24.0);
        assert_eq!(Theme::BUBBLE_RADIUS, 16.0);
    }
}
