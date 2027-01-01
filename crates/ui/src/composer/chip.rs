use super::*;

pub(super) struct ChipAttachment {
    pub(super) image: Option<std::sync::Arc<gpui::Image>>,
}

pub(super) const CHIP_ICON_SLOT: &str = "\u{00A0}\u{00A0}\u{00A0}\u{00A0}\u{00A0}";

pub(super) const CHIP_TRAILING_PAD: &str = "\u{00A0}\u{00A0}";

pub(crate) const CHIP_PAD_FAMILY: &str = "Geist";

const CHIP_ICON_SIZE: f32 = 14.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChipKind {
    Image,
    Skill,
    Command,
    File,
    Directory,

    Chat,

    Annotation,
}

pub(crate) enum ChipIcon {
    Glyph(&'static str),
    FileTheme(SharedString),
}

pub(crate) fn chip_pad_ranges(range: &Range<usize>) -> [Range<usize>; 2] {
    let lead_end = (range.start + MENTION_SIDE_PAD.len() + CHIP_ICON_SLOT.len()).min(range.end);
    let trail_start = range
        .end
        .saturating_sub(CHIP_TRAILING_PAD.len())
        .max(lead_end);
    [range.start..lead_end, trail_start..range.end]
}

pub(super) fn label_center_offset(
    row_top: f32,
    line_height: f32,
    ascent: f32,
    descent: f32,
    cap_height: f32,
    scale: f32,
) -> f32 {
    if cap_height <= 0.0 {
        return 0.0;
    }

    let snap = |y: f32| {
        let device = y * scale;
        let rounded = if device.fract().abs() == 0.5 {
            device.trunc()
        } else {
            device.round()
        };
        rounded / scale
    };
    let baseline = snap(row_top + (line_height - ascent - descent) / 2.0 + ascent);
    let offset = baseline - cap_height / 2.0 - (row_top + line_height / 2.0);

    snap(offset)
}

pub(crate) fn chip_label_offset(
    line: &gpui::LineLayout,
    label: usize,
    row_top: Pixels,
    line_height: Pixels,
    room: Pixels,
    window: &Window,
) -> Pixels {
    let Some(font_id) = line
        .runs
        .iter()
        .find(|run| run.glyphs.iter().any(|glyph| glyph.index >= label))
        .map(|run| run.font_id)
    else {
        return px(0.0);
    };
    let cap_height = window.text_system().cap_height(font_id, line.font_size);
    let offset = label_center_offset(
        f32::from(row_top),
        f32::from(line_height),
        f32::from(line.ascent),
        f32::from(line.descent),
        f32::from(cap_height),
        window.scale_factor(),
    );
    px(offset.clamp(-f32::from(room), f32::from(room)))
}

pub(crate) fn text_chip_label_offset(
    layout: &gpui::TextLayout,
    label: usize,
    row_top: Pixels,
    room: Pixels,
    window: &Window,
) -> Pixels {
    let mut start = 0;
    for line in layout.line_layouts() {
        let end = start + line.unwrapped_layout.len;
        if label < end {
            return chip_label_offset(
                &line.unwrapped_layout,
                label - start,
                row_top,
                layout.line_height(),
                room,
                window,
            );
        }
        start = end + 1;
    }
    px(0.0)
}

pub(super) fn chip_pad_overrides(spans: &[SentMentionSpan]) -> Vec<Range<usize>> {
    spans
        .iter()
        .flat_map(|span| chip_pad_ranges(&span.range))
        .filter(|range| !range.is_empty())
        .collect()
}

pub(crate) fn chip_icon(
    kind: ChipKind,
    path: &str,
    appearance: crate::theme::Appearance,
) -> ChipIcon {
    use crate::file_icons::{FileIconIdentity, asset_path};
    match kind {
        ChipKind::Image => ChipIcon::Glyph(crate::icons::GALLERY),
        ChipKind::Skill => ChipIcon::Glyph(crate::icons::MAGIC_STICK_3),
        ChipKind::Command => ChipIcon::Glyph(crate::icons::COMMAND),
        ChipKind::Chat => ChipIcon::Glyph(crate::icons::CHAT_ROUND_LINE),
        ChipKind::Annotation => ChipIcon::Glyph(crate::icons::CURSOR),
        ChipKind::File => ChipIcon::FileTheme(asset_path(FileIconIdentity::file(path), appearance)),
        ChipKind::Directory => ChipIcon::FileTheme(asset_path(
            FileIconIdentity::directory(path.trim_end_matches('/'), false),
            appearance,
        )),
    }
}

pub(crate) fn paint_chip(
    window: &mut Window,
    chip: Bounds<Pixels>,
    icon: Option<&ChipIcon>,
    theme: &Theme,
    cx: &App,
) {
    window.paint_quad(quad(
        chip,
        px(5.0),
        theme.ink(0.09),
        px(0.0),
        gpui::transparent_black(),
        BorderStyle::default(),
    ));
    let Some(icon) = icon else {
        return;
    };
    let well = chip.size.height - px(2.0);
    let well_bounds = Bounds::new(chip.origin + point(px(1.0), px(1.0)), size(well, well));
    window.paint_quad(quad(
        well_bounds,
        px(4.0),
        crate::file_icons::well_bg(theme),
        px(0.0),
        gpui::transparent_black(),
        BorderStyle::default(),
    ));

    let side = px(CHIP_ICON_SIZE).min(well - px(4.0));
    let bounds = Bounds::new(
        well_bounds.origin + point((well - side) / 2.0, (well - side) / 2.0),
        size(side, side),
    );
    match icon {
        ChipIcon::Glyph(path) => {
            let _ = window.paint_svg(
                bounds,
                (*path).into(),
                None,
                gpui::TransformationMatrix::default(),
                theme.text_muted,
                cx,
            );
        }
        ChipIcon::FileTheme(path) => {
            if let Some(image) = crate::file_icons::raster(path, cx) {
                let _ = window.paint_image(bounds, Default::default(), image, 0, false);
            }
        }
    }
}

pub(crate) fn chip_text(
    text: SharedString,
    spans: Vec<SentMentionSpan>,
    theme: &Theme,
) -> gpui::AnyElement {
    if spans.is_empty() {
        return text.into_any_element();
    }

    let pads = chip_pad_overrides(&spans);
    let styled = gpui::StyledText::new(text)
        .with_highlights(
            pads.iter()
                .map(|range| (range.clone(), gpui::HighlightStyle::default())),
        )
        .with_font_family_overrides(
            pads.into_iter()
                .map(|range| (range, SharedString::from(CHIP_PAD_FAMILY))),
        );
    let layout = styled.layout().clone();
    let icons: Vec<ChipIcon> = spans
        .iter()
        .map(|span| chip_icon(span.kind, &span.path, theme.appearance))
        .collect();
    let theme = theme.clone();
    let underlay = gpui::canvas(
        |_, _, _| (),
        move |_, _, window, cx| {
            for (span, icon) in spans.iter().zip(&icons) {
                let label = chip_pad_ranges(&span.range)[0].end;
                for (row, rect) in
                    crate::markdown::render::range_rects(&layout, &span.range, 0.0, 2.0)
                        .into_iter()
                        .enumerate()
                {
                    let row_top = rect.origin.y - px(2.0);
                    let offset = text_chip_label_offset(&layout, label, row_top, px(2.0), window);
                    let rect = Bounds::new(rect.origin + point(px(0.0), offset), rect.size);
                    paint_chip(window, rect, (row == 0).then_some(icon), &theme, cx);
                }
            }
        },
    )
    .absolute()
    .size_full();
    div()
        .relative()
        .child(underlay)
        .child(styled)
        .into_any_element()
}
