use crate::image_media::MediaImage;
use gpui::SharedString;
use std::collections::{HashMap, HashSet};

pub(crate) const MAX_RETAINED_BYTES: usize = 64 * 1024 * 1024;
const MAX_ENTRIES: usize = 64;

pub(crate) enum Lookup {
    Pending,
    Ready(MediaImage),
    Failed(SharedString),
}

enum State {
    Pending,
    Ready(MediaImage),
    Failed(SharedString),
}

struct Entry {
    state: State,

    used: u64,

    rows: Vec<SharedString>,
}

#[derive(Default)]
pub(crate) struct MermaidCache {
    entries: HashMap<String, Entry>,
    frame: u64,
    style: Option<u32>,
    view: Option<((f32, f32), f32)>,
    new_requests: bool,

    source_visible: HashSet<SharedString>,
}

pub(crate) fn frame_row(frame_id: &str) -> &str {
    frame_id
        .rsplit_once("-mermaid-")
        .map_or(frame_id, |(row, _)| row)
}

impl MermaidCache {
    pub(crate) fn begin_frame(&mut self, style: u32) -> Vec<MediaImage> {
        self.frame += 1;
        if self.style == Some(style) {
            return Vec::new();
        }
        self.style = Some(style);
        self.drain()
    }

    pub(crate) fn set_view(&mut self, target: (f32, f32), scale: f32) -> Vec<MediaImage> {
        if self.view == Some((target, scale)) {
            return Vec::new();
        }
        self.view = Some((target, scale));
        let mut retired = Vec::new();
        let mut used = self.retained_bytes();
        for entry in self.entries.values_mut() {
            if let State::Ready(media) = &mut entry.state {
                let others = used - media.bytes;
                let next =
                    media.preview_within(target, scale, MAX_RETAINED_BYTES.saturating_sub(others));
                if !std::sync::Arc::ptr_eq(&media.image, &next.image) {
                    used = others + next.bytes;
                    retired.push(std::mem::replace(media, next));
                }
            }
        }
        retired
    }

    pub(crate) fn request(&mut self, code: &str, frame_id: &str) -> Lookup {
        let frame = self.frame;
        let entry = match self.entries.get_mut(code) {
            Some(entry) => entry,
            None => {
                self.new_requests = true;
                self.entries.entry(code.to_owned()).or_insert(Entry {
                    state: State::Pending,
                    used: frame,
                    rows: Vec::new(),
                })
            }
        };
        entry.used = frame;
        let row = frame_row(frame_id);
        if !entry.rows.iter().any(|known| known == row) {
            entry.rows.push(row.to_owned().into());
        }
        match &entry.state {
            State::Pending => Lookup::Pending,
            State::Ready(media) => Lookup::Ready(media.clone()),
            State::Failed(reason) => Lookup::Failed(reason.clone()),
        }
    }

    pub(crate) fn take_new_requests(&mut self) -> bool {
        std::mem::take(&mut self.new_requests)
    }

    pub(crate) fn next_job(&mut self) -> Option<String> {
        let frame = self.frame;
        self.entries.retain(|_, entry| {
            !matches!(entry.state, State::Pending) || frame.saturating_sub(entry.used) <= 1
        });
        self.entries
            .iter()
            .filter(|(_, entry)| matches!(entry.state, State::Pending))
            .max_by_key(|(_, entry)| entry.used)
            .map(|(code, _)| code.clone())
    }

    pub(crate) fn finish(
        &mut self,
        code: String,
        style: u32,
        result: Result<MediaImage, String>,
    ) -> Option<(Vec<SharedString>, Vec<MediaImage>)> {
        if self.style != Some(style) {
            return None;
        }
        let state = match result {
            Ok(media) => State::Ready(match self.view {
                Some((target, scale)) => media.preview_for_view(target, scale),
                None => media,
            }),
            Err(reason) => State::Failed(reason.into()),
        };
        let frame = self.frame;
        let entry = self.entries.entry(code).or_insert(Entry {
            state: State::Pending,
            used: frame,
            rows: Vec::new(),
        });
        entry.state = state;
        let rows = entry.rows.clone();
        Some((rows, self.evict()))
    }

    fn evict(&mut self) -> Vec<MediaImage> {
        let mut released = Vec::new();
        let frame = self.frame;
        while self.retained_bytes() > MAX_RETAINED_BYTES || self.entries.len() > MAX_ENTRIES {
            let Some(code) = self
                .entries
                .iter()
                .filter(|(_, entry)| {
                    !matches!(entry.state, State::Pending) && frame.saturating_sub(entry.used) > 1
                })
                .min_by_key(|(_, entry)| entry.used)
                .map(|(code, _)| code.clone())
            else {
                break;
            };
            if let Some(Entry {
                state: State::Ready(media),
                ..
            }) = self.entries.remove(&code)
            {
                released.push(media);
            }
        }
        released
    }

    pub(crate) fn retained_bytes(&self) -> usize {
        self.entries
            .values()
            .filter_map(|entry| match &entry.state {
                State::Ready(media) => Some(media.bytes),
                _ => None,
            })
            .sum()
    }

    pub(crate) fn drain(&mut self) -> Vec<MediaImage> {
        self.entries
            .drain()
            .filter_map(|(_, entry)| match entry.state {
                State::Ready(media) => Some(media),
                _ => None,
            })
            .collect()
    }

    pub(crate) fn source_visible(&self, frame_id: &str) -> bool {
        self.source_visible.contains(frame_id)
    }

    pub(crate) fn toggle_source(&mut self, frame_id: &SharedString) {
        if !self.source_visible.remove(frame_id) {
            self.source_visible.insert(frame_id.clone());
        }
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn ready_count(&self) -> usize {
        self.entries
            .values()
            .filter(|entry| matches!(entry.state, State::Ready(_)))
            .count()
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn ready_media(&self) -> Option<MediaImage> {
        self.entries.values().find_map(|entry| match &entry.state {
            State::Ready(media) => Some(media.clone()),
            _ => None,
        })
    }

    pub(crate) fn has_source_toggles(&self) -> bool {
        !self.source_visible.is_empty()
    }

    pub(crate) fn retain_rows(&mut self, rows: &HashSet<&str>) {
        self.source_visible
            .retain(|frame_id| rows.contains(frame_row(frame_id)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn media(width: u32) -> MediaImage {
        crate::image_media::decode_image(
            "image/svg+xml",
            format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="40"><rect width="{width}" height="40"/></svg>"#
            )
            .into_bytes(),
        )
        .unwrap()
    }

    #[test]
    fn requests_queue_once_and_track_their_rows() {
        let mut cache = MermaidCache::default();
        assert!(cache.begin_frame(1).is_empty());
        assert!(matches!(
            cache.request("graph TD; A-->B", "chat#p.0-mermaid-3"),
            Lookup::Pending
        ));
        assert!(matches!(
            cache.request("graph TD; A-->B", "chat#p.2-mermaid-0"),
            Lookup::Pending
        ));
        assert!(cache.take_new_requests());
        assert!(!cache.take_new_requests());
        let code = cache.next_job().unwrap();
        let (rows, released) = cache.finish(code, 1, Ok(media(80))).unwrap();
        assert_eq!(rows, ["chat#p.0", "chat#p.2"]);
        assert!(released.is_empty());
        assert!(matches!(
            cache.request("graph TD; A-->B", "chat#p.0-mermaid-3"),
            Lookup::Ready(_)
        ));
        assert!(!cache.take_new_requests());
        assert!(cache.next_job().is_none());
    }

    #[test]
    fn requests_that_scrolled_away_are_dropped_before_rendering() {
        let mut cache = MermaidCache::default();
        cache.begin_frame(1);
        cache.request("a", "row-mermaid-0");
        cache.begin_frame(1);
        cache.request("b", "row2-mermaid-0");

        assert!(cache.next_job().is_some());
        cache.begin_frame(1);
        cache.request("b", "row2-mermaid-0");
        assert_eq!(cache.next_job().as_deref(), Some("b"));
        cache.finish("b".into(), 1, Err("bad".into()));
        assert!(cache.next_job().is_none());
        assert!(matches!(
            cache.request("b", "row2-mermaid-0"),
            Lookup::Failed(_)
        ));
    }

    #[test]
    fn theme_changes_discard_diagrams_and_obsolete_results() {
        let mut cache = MermaidCache::default();
        cache.begin_frame(1);
        cache.request("a", "row-mermaid-0");
        cache.finish("a".into(), 1, Ok(media(80)));
        assert_eq!(cache.begin_frame(2).len(), 1);
        assert!(matches!(
            cache.request("a", "row-mermaid-0"),
            Lookup::Pending
        ));
        assert!(cache.finish("a".into(), 1, Ok(media(80))).is_none());
        assert!(matches!(
            cache.request("a", "row-mermaid-0"),
            Lookup::Pending
        ));
    }

    #[test]
    fn eviction_spares_diagrams_painted_in_the_latest_passes() {
        let mut cache = MermaidCache::default();
        for ix in 0..MAX_ENTRIES {
            cache.begin_frame(1);
            let code = format!("graph {ix}");
            cache.request(&code, &format!("row{ix}-mermaid-0"));
            cache.finish(code, 1, Err("bad".into()));
        }
        cache.begin_frame(1);
        cache.begin_frame(1);
        cache.request("graph 0", "row0-mermaid-0");
        cache.request("fresh", "fresh-mermaid-0");
        cache.finish("fresh".into(), 1, Ok(media(80)));
        assert_eq!(cache.entries.len(), MAX_ENTRIES);
        assert!(cache.entries.contains_key("graph 0"));
        assert!(cache.entries.contains_key("fresh"));
        assert!(!cache.entries.contains_key("graph 1"));
    }

    #[test]
    fn source_toggles_follow_their_rows() {
        let mut cache = MermaidCache::default();
        let frame: SharedString = "chat#p.0-mermaid-2".into();
        cache.toggle_source(&frame);
        assert!(cache.source_visible(&frame));
        cache.retain_rows(&HashSet::from(["chat#p.0"]));
        assert!(cache.source_visible(&frame));
        cache.retain_rows(&HashSet::from(["chat#p.1"]));
        assert!(!cache.source_visible(&frame));
    }
}
