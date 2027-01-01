use std::path::Path;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use space_proto::UsageSummary;

use crate::settings::profile::{
    activity_color, activity_month_labels, format_compact, format_days,
};
use crate::theme::{Appearance, Theme};
use crate::typography;

pub const WIDTH: u32 = 1920;
pub const HEIGHT: u32 = 1080;

const MARGIN: f32 = 80.0;
const AVATAR: f32 = 120.0;
const LOGO_SIZE: f32 = 112.0;
const STATS_TOP: f32 = 856.0;

const STATS_INSET: f32 = 12.0;
const STAT_LABEL_SIZE: f32 = 34.0;
const STAT_VALUE_SIZE: f32 = 80.0;

const LABEL_GAP: f32 = 12.0;

const GRID_WEEKS: usize = 26;

const NAME_GAP: f32 = 72.0;
const NAME_SIZE: f32 = 72.0;
const SUBTITLE_SIZE: f32 = 36.0;
const MONTH_SIZE: f32 = 28.0;

const LOGO: &str = include_str!("../assets/icons/space-logo.svg");

pub struct ShareCard<'a> {
    pub name: &'a str,
    pub avatar: Option<&'a Path>,
    pub summary: Option<&'a UsageSummary>,
}

impl ShareCard<'_> {
    pub fn svg(&self, theme: &Theme) -> String {
        let bg = match theme.appearance {
            Appearance::Dark => theme.bg,
            Appearance::Light => theme.surface,
        };
        let text = hex(theme.text);
        let muted = hex(theme.text_muted);
        let border = hex(theme.border);
        let mut out = String::with_capacity(64 * 1024);
        out.push_str(&format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="{WIDTH}" height="{HEIGHT}" viewBox="0 0 {WIDTH} {HEIGHT}">"#
        ));

        out.push_str(&format!(
            r#"<rect width="{WIDTH}" height="{HEIGHT}" fill="{}"/>"#,
            hex(bg)
        ));

        let avatar_x = MARGIN;
        let avatar_y = MARGIN;
        out.push_str(&format!(
            r#"<defs><clipPath id="avatar"><circle cx="{}" cy="{}" r="{}"/></clipPath></defs>"#,
            avatar_x + AVATAR / 2.0,
            avatar_y + AVATAR / 2.0,
            AVATAR / 2.0
        ));
        match avatar_href(self.avatar) {
            Some(href) => out.push_str(&format!(
                r#"<image x="{avatar_x}" y="{avatar_y}" width="{AVATAR}" height="{AVATAR}" preserveAspectRatio="xMidYMid slice" clip-path="url(#avatar)" href="{}"/>"#,
                escape(&href)
            )),
            None => {

                out.push_str(&format!(
                    r#"<circle cx="{}" cy="{}" r="{}" fill="{}"/>"#,
                    avatar_x + AVATAR / 2.0,
                    avatar_y + AVATAR / 2.0,
                    AVATAR / 2.0,
                    over(theme.accent.opacity(0.14), bg)
                ));
                let initials_size = AVATAR * crate::profile::AVATAR_INITIALS_SCALE;
                out.push_str(&format!(
                    r#"<text x="{}" y="{}" text-anchor="middle" font-family="Geist" font-size="{initials_size}" font-weight="600" fill="{}">{}</text>"#,
                    avatar_x + AVATAR / 2.0,

                    avatar_y + AVATAR / 2.0 + initials_size * 0.36,
                    hex(theme.accent),
                    escape(&crate::profile::initials(self.name))
                ));
            }
        }

        let name_x = avatar_x + AVATAR + 28.0;
        let logo_x = WIDTH as f32 - MARGIN - LOGO_SIZE;
        let name = fit_name(self.name, logo_x - NAME_GAP - name_x, NAME_SIZE);
        out.push_str(&format!(
            r#"<text x="{name_x}" y="{}" font-family="Geist" font-size="{NAME_SIZE}" font-weight="600" fill="{text}">{}</text>"#,
            avatar_y + 60.0,
            escape(&name)
        ));
        out.push_str(&format!(
            r#"<text x="{name_x}" y="{}" font-family="Geist" font-size="{SUBTITLE_SIZE}" font-weight="400" fill="{muted}">{}</text>"#,
            avatar_y + 110.0,
            escape(&self.subtitle())
        ));

        let logo = LOGO.replace("currentColor", &text);
        if let (Some(open), Some(close)) = (logo.find('>'), logo.rfind("</svg>")) {
            let inner = &logo[open + 1..close];
            let scale = LOGO_SIZE / 768.0;
            out.push_str(&format!(
                r#"<g transform="translate({logo_x}, {}) scale({scale})">{inner}</g>"#,
                MARGIN
            ));
        }

        let daily = self.summary.map(|s| s.daily.as_slice()).unwrap_or(&[]);
        let max = daily.iter().map(|b| b.total()).max().unwrap_or(0).max(1);
        let weeks = last_weeks(daily);
        let available = WIDTH as f32 - 2.0 * MARGIN;
        let gap = 8.0;
        let count = weeks.len().max(1) as f32;
        let cell = ((available - gap * (count - 1.0)) / count).max(4.0);

        let grid_height = if weeks.is_empty() {
            0.0
        } else {
            7.0 * cell + 6.0 * gap
        };
        let block_height = MONTH_SIZE + LABEL_GAP + grid_height;
        let band_top = MARGIN + AVATAR;
        let band_bottom = STATS_TOP + STATS_INSET;
        let block_top = band_top + ((band_bottom - band_top - block_height) / 2.0).max(0.0);
        let month_y = block_top + MONTH_SIZE * 0.75;
        let grid_top = block_top + MONTH_SIZE + LABEL_GAP;

        let visible: Vec<space_proto::UsageBucket> =
            weeks.iter().flat_map(|week| week.iter().cloned()).collect();
        let labels = activity_month_labels(&visible);
        for (week_ix, week) in weeks.iter().enumerate() {
            let x = MARGIN + week_ix as f32 * (cell + gap);
            if let Some(label) = labels.get(week_ix).and_then(Option::as_deref) {
                out.push_str(&format!(
                    r#"<text x="{}" y="{month_y}" text-anchor="middle" font-family="Geist" font-size="{MONTH_SIZE}" font-weight="400" fill="{muted}">{}</text>"#,
                    x + cell / 2.0,
                    escape(label)
                ));
            }
            for (day_ix, bucket) in week.iter().enumerate() {
                let y = grid_top + day_ix as f32 * (cell + gap);
                out.push_str(&format!(
                    r#"<rect x="{x}" y="{y}" width="{cell}" height="{cell}" rx="{}" fill="{}"/>"#,
                    cell * 0.2,
                    over(activity_color(theme, bucket.total(), max), bg)
                ));
            }
        }

        let (lifetime, peak, streak) = match self.summary {
            Some(s) => (s.lifetime, s.peak_day.as_ref(), s.streak),
            None => Default::default(),
        };
        let has_usage = lifetime.runs > 0;
        let cells: [(String, String); 5] = [
            (
                if has_usage {
                    format_compact(lifetime.total())
                } else {
                    "—".to_string()
                },
                "Lifetime tokens".to_string(),
            ),
            (
                peak.map(|p| format_compact(p.total()))
                    .unwrap_or_else(|| "—".to_string()),
                "Peak day".to_string(),
            ),
            (
                if lifetime.runs == 0 {
                    "—".to_string()
                } else {
                    lifetime.runs.to_string()
                },
                "Total prompts".to_string(),
            ),
            (format_days(streak.current), "Current streak".to_string()),
            (format_days(streak.longest), "Longest streak".to_string()),
        ];
        let bar_bottom = HEIGHT as f32 - MARGIN;
        let cell_width = available / 5.0;

        for ix in 1..cells.len() {
            let x = MARGIN + cell_width * ix as f32;
            out.push_str(&format!(
                r#"<line x1="{x}" y1="{}" x2="{x}" y2="{}" stroke="{border}" stroke-opacity="0.5" stroke-width="2" shape-rendering="crispEdges"/>"#,
                STATS_TOP + STATS_INSET,
                bar_bottom - 6.0
            ));
        }
        for (ix, (value, label)) in cells.iter().enumerate() {
            let center = MARGIN + cell_width * (ix as f32 + 0.5);
            out.push_str(&format!(
                r#"<text x="{center}" y="{}" text-anchor="middle" font-family="Geist" font-size="{STAT_LABEL_SIZE}" font-weight="400" fill="{muted}">{}</text>"#,
                STATS_TOP + 44.0,
                escape(label)
            ));
            out.push_str(&format!(
                r#"<text x="{center}" y="{}" text-anchor="middle" font-family="Geist" font-size="{STAT_VALUE_SIZE}" font-weight="600" fill="{text}">{}</text>"#,
                STATS_TOP + 126.0,
                escape(value)
            ));
        }

        out.push_str("</svg>");
        out
    }

    fn subtitle(&self) -> String {
        "My last six months with Space".to_string()
    }
}

pub fn png(card: &ShareCard<'_>, theme: &Theme) -> Result<Vec<u8>, String> {
    let svg = card.svg(theme);
    let mut database = fontdb::Database::new();
    for face in typography::bundled_font_faces() {
        database.load_font_data(face.to_vec());
    }
    database.set_sans_serif_family("Geist");
    database.set_monospace_family("Geist Mono");
    let options = usvg::Options {
        fontdb: std::sync::Arc::new(database),
        ..Default::default()
    };
    let tree = usvg::Tree::from_str(&svg, &options)
        .map_err(|err| format!("Couldn't compose the activity card: {err}"))?;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(WIDTH, HEIGHT)
        .ok_or_else(|| "Couldn't allocate the activity card".to_string())?;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::default(),
        &mut pixmap.as_mut(),
    );
    pixmap
        .encode_png()
        .map_err(|err| format!("Couldn't encode the activity card: {err}"))
}

fn hex(color: gpui::Hsla) -> String {
    let rgba: gpui::Rgba = color.into();
    rgb(rgba.r, rgba.g, rgba.b)
}

fn rgb(r: f32, g: f32, b: f32) -> String {
    let channel = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}", channel(r), channel(g), channel(b))
}

fn over(color: gpui::Hsla, backdrop: gpui::Hsla) -> String {
    let front: gpui::Rgba = color.into();
    let back: gpui::Rgba = backdrop.into();
    let blend = |front: f32, back: f32, alpha: f32| front * alpha + back * (1.0 - alpha);
    let alpha = front.a.clamp(0.0, 1.0);
    rgb(
        blend(front.r, back.r, alpha),
        blend(front.g, back.g, alpha),
        blend(front.b, back.b, alpha),
    )
}

fn avatar_href(path: Option<&Path>) -> Option<String> {
    let path = path?;
    let metadata = std::fs::metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > crate::profile::MAX_AVATAR_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() as u64 > crate::profile::MAX_AVATAR_BYTES {
        return None;
    }
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    reader.limits(crate::image_media::raster_limits());
    let decoded = reader.decode().ok()?;
    let mut png = std::io::Cursor::new(Vec::new());
    decoded
        .write_to(&mut png, image::ImageFormat::Png)
        .ok()?;
    Some(format!(
        "data:image/png;base64,{}",
        STANDARD.encode(png.into_inner())
    ))
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn name_face() -> Option<ttf_parser::Face<'static>> {
    let mut fallback = None;
    for data in typography::bundled_font_faces() {
        let Ok(face) = ttf_parser::Face::parse(data, 0) else {
            continue;
        };
        let family = face.names().into_iter().find_map(|name| {
            matches!(
                name.name_id,
                ttf_parser::name_id::FAMILY | ttf_parser::name_id::TYPOGRAPHIC_FAMILY
            )
            .then(|| name.to_string())
            .flatten()
        });
        if family.as_deref() != Some("Geist") {
            continue;
        }
        if face.weight().to_number() == 600 {
            return Some(face);
        }
        fallback.get_or_insert(face);
    }
    fallback
}

fn text_width(face: &ttf_parser::Face<'_>, text: &str, size: f32) -> f32 {
    let upem = f32::from(face.units_per_em());
    let advance: f32 = text
        .chars()
        .map(|ch| {
            face.glyph_index(ch)
                .and_then(|id| face.glyph_hor_advance(id))
                .map_or(upem, f32::from)
        })
        .sum();
    advance / upem * size
}

fn fit_name(name: &str, max_width: f32, size: f32) -> String {
    let Some(face) = name_face() else {
        return name.to_string();
    };
    if text_width(&face, name, size) <= max_width {
        return name.to_string();
    }
    let mut kept = String::new();
    for ch in name.chars() {
        let mut probe = kept.clone();
        probe.push(ch);
        probe.push('…');
        if text_width(&face, &probe, size) > max_width {
            break;
        }
        kept.push(ch);
    }
    kept.truncate(kept.trim_end().len());
    kept.push('…');
    kept
}

fn last_weeks(daily: &[space_proto::UsageBucket]) -> Vec<&[space_proto::UsageBucket]> {
    let weeks: Vec<&[space_proto::UsageBucket]> = daily.chunks(7).collect();
    weeks[weeks.len().saturating_sub(GRID_WEEKS)..].to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn svg_carries_the_identity_and_the_theme() {
        let theme = Theme::default();
        let card = ShareCard {
            name: "Ada & <Lovelace>",
            avatar: None,
            summary: None,
        };
        let svg = card.svg(&theme);
        assert!(svg.starts_with("<svg"));
        assert!(svg.ends_with("</svg>"));
        assert!(svg.contains("1920"));
        assert!(svg.contains("1080"));

        assert!(svg.contains("Ada &amp; &lt;Lovelace&gt;"));
        assert!(!svg.contains("<Lovelace>"));

        assert!(svg.contains(&hex(theme.bg)));
        assert!(svg.contains("My last six months with Space"));
    }

    #[test]
    fn the_grid_covers_only_the_last_six_months() {
        let theme = Theme::default();

        let daily = (0..53 * 7)
            .map(|day| space_proto::UsageBucket {
                label: String::new(),
                at: day * 24 * 60 * 60 * 1000,
                input: (day as u64 % 5) * 100,
                output: 0,
            })
            .collect();
        let summary = UsageSummary {
            lifetime: Default::default(),
            peak_day: None,
            by_model: Vec::new(),
            daily,
            streak: Default::default(),
        };
        let card = ShareCard {
            name: "Ada",
            avatar: None,
            summary: Some(&summary),
        };
        let svg = card.svg(&theme);

        assert_eq!(
            last_weeks(&summary.daily)
                .iter()
                .map(|week| week.len())
                .sum::<usize>(),
            GRID_WEEKS * 7
        );
        assert!(svg.starts_with("<svg"));
    }

    #[test]
    fn long_names_are_cut_with_an_ellipsis() {
        let theme = Theme::default();
        let long = "Ada Lovelace von Neumann, Countess of Computing ".repeat(4);
        let card = ShareCard {
            name: &long,
            avatar: None,
            summary: None,
        };
        let svg = card.svg(&theme);
        assert!(svg.contains('…'));
        assert!(!svg.contains(long.trim()));

        let short = ShareCard {
            name: "Ada",
            avatar: None,
            summary: None,
        };
        assert!(short.svg(&theme).contains(">Ada<"));
    }

    #[test]
    fn translucent_roles_composite_over_the_background() {
        let theme = Theme::default();
        let card = ShareCard {
            name: "Ada",
            avatar: None,
            summary: None,
        };
        let svg = card.svg(&theme);

        assert!(!svg.contains("#000000"));

        let blended = over(theme.wash(0.06), theme.bg);
        assert_ne!(blended, hex(theme.bg));
        assert_ne!(blended, hex(theme.wash(1.0)));
    }

    #[test]
    fn png_is_a_full_size_image() {
        let theme = Theme::default();
        let card = ShareCard {
            name: "Ada",
            avatar: None,
            summary: None,
        };
        let png = png(&card, &theme).expect("the card renders");

        assert_eq!(&png[..8], &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
        let width = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
        let height = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
        assert_eq!((width, height), (WIDTH, HEIGHT));
    }
}
