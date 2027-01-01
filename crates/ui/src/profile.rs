use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use gpui::prelude::*;
use gpui::{AnyElement, div, img, px};

use crate::image_media::MediaImage;
use crate::theme::Theme;

pub const FALLBACK_NAME: &str = "Local";

const OS_NAME_MAX_CHARS: usize = 256;

pub const MAX_AVATAR_BYTES: u64 = 4 * 1024 * 1024;

pub const AVATAR_DIR: &str = "profile";

pub fn os_user_name() -> String {
    os_user_name_with(cfg!(windows), |name| std::env::var_os(name))
}

pub fn display_name(override_name: Option<&str>) -> String {
    override_name
        .filter(|name| !name.trim().is_empty())
        .map(|name| name.trim().to_string())
        .unwrap_or_else(os_user_name)
}

pub fn initials(name: &str) -> String {
    let mut letters = name
        .split_whitespace()
        .filter_map(|word| word.chars().next())
        .take(2)
        .flat_map(char::to_uppercase)
        .collect::<String>();
    if letters.is_empty() {
        letters.push('?');
    }
    letters
}

fn os_user_name_with(windows: bool, mut env: impl FnMut(&str) -> Option<OsString>) -> String {
    let candidates: &[&str] = if windows {
        &["USERNAME", "USERPROFILE", "HOME"]
    } else {
        &["USER", "LOGNAME", "HOME"]
    };
    for key in candidates {
        let Some(value) = env(key) else {
            continue;
        };
        let value = value.to_string_lossy();
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        let name = if matches!(*key, "USERPROFILE" | "HOME") {
            value
                .rsplit(['\\', '/'])
                .next()
                .unwrap_or_default()
                .to_string()
        } else {
            value.to_string()
        };
        let name = name
            .trim()
            .chars()
            .take(OS_NAME_MAX_CHARS)
            .collect::<String>();
        if !name.is_empty() {
            return name;
        }
    }
    FALLBACK_NAME.to_string()
}

pub fn valid_avatar_name(file: &str) -> bool {
    let file = file.trim();
    !file.is_empty() && !file.contains(['/', '\\', ':']) && file != "." && file != ".."
}

pub fn avatar_path(data_dir: &Path, file: Option<&str>) -> Option<PathBuf> {
    let file = file?.trim();
    if !valid_avatar_name(file) {
        return None;
    }
    Some(data_dir.join(AVATAR_DIR).join(file))
}

type AvatarKey = (PathBuf, Option<std::time::SystemTime>, u64);

pub(crate) fn avatar_media(data_dir: &Path, file: Option<&str>) -> Option<MediaImage> {
    let path = avatar_path(data_dir, file)?;
    let metadata = std::fs::metadata(&path).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_AVATAR_BYTES {
        return None;
    }
    let key: AvatarKey = (path.clone(), metadata.modified().ok(), metadata.len());
    static CACHE: OnceLock<Mutex<Option<(AvatarKey, MediaImage)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(None));

    {
        let guard = cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((cached, media)) = guard.as_ref()
            && *cached == key
        {
            return Some(media.clone());
        }
    }
    let bytes = std::fs::read(&path).ok()?;
    let media = crate::image_media::decode_raster_image(bytes, MAX_AVATAR_BYTES as usize).ok()?;
    let mut guard = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    *guard = Some((key, media.clone()));
    Some(media)
}

pub fn store_avatar(data_dir: &Path, source: &Path) -> Result<String, String> {
    let metadata =
        std::fs::metadata(source).map_err(|err| format!("Couldn't read that image: {err}"))?;
    if !metadata.is_file() {
        return Err("Pick an image file.".into());
    }
    if metadata.len() > MAX_AVATAR_BYTES {
        return Err("Pick an image smaller than 4 MB.".into());
    }
    let bytes = std::fs::read(source).map_err(|err| format!("Couldn't read that image: {err}"))?;

    crate::image_media::decode_raster_image(bytes.clone(), MAX_AVATAR_BYTES as usize)
        .map_err(|_| "That file isn't a supported image.".to_string())?;
    let extension = source
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase)
        .filter(|ext| {
            matches!(
                ext.as_str(),
                "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "tif" | "tiff" | "ico"
            )
        })
        .unwrap_or_else(|| "png".into());
    let file = format!("avatar.{extension}");
    let dir = data_dir.join(AVATAR_DIR);
    std::fs::create_dir_all(&dir).map_err(|err| format!("Couldn't save the picture: {err}"))?;
    let destination = dir.join(&file);
    let temporary = dir.join(format!(".avatar.tmp-{}", std::process::id()));
    std::fs::write(&temporary, &bytes)
        .map_err(|err| format!("Couldn't save the picture: {err}"))?;
    std::fs::rename(&temporary, &destination)
        .map_err(|err| format!("Couldn't save the picture: {err}"))?;
    for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path != destination
            && path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("avatar."))
        {
            let _ = std::fs::remove_file(path);
        }
    }
    Ok(file)
}

pub fn remove_avatar(data_dir: &Path) {
    let dir = data_dir.join(AVATAR_DIR);
    for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("avatar.") || name.starts_with(".avatar.tmp-"))
        {
            let _ = std::fs::remove_file(path);
        }
    }
}

pub(crate) const AVATAR_INITIALS_SCALE: f32 = 0.42;

pub(crate) fn avatar_element(
    size: f32,
    name: &str,
    media: Option<&MediaImage>,
    theme: &Theme,
) -> AnyElement {
    let frame = div()
        .flex_none()
        .size(px(size))
        .rounded_full()
        .overflow_hidden()
        .flex()
        .items_center()
        .justify_center();
    match media {
        Some(media) => frame
            .child(crate::rounded_clip::rounded_clip(
                size / 2.0,
                img(media.image.clone())
                    .size_full()
                    .object_fit(gpui::ObjectFit::Cover),
            ))
            .into_any_element(),
        None => {
            let letters = initials(name);
            let compact = size < 24.0;
            let glyphs: String = if compact {
                letters.chars().take(1).collect()
            } else {
                letters
            };
            let scale = if compact {
                AVATAR_INITIALS_SCALE + 0.08
            } else {
                AVATAR_INITIALS_SCALE
            };
            frame
                .bg(theme.accent.opacity(0.14))
                .text_color(theme.accent)
                .child(
                    div()
                        .w_full()
                        .text_center()
                        .font_family(theme.font_sans.clone())
                        .text_size(px(size * scale))
                        .line_height(px(size))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(glyphs),
                )
                .into_any_element()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn resolve(windows: bool, vars: &[(&str, &str)]) -> String {
        let vars: HashMap<String, OsString> = vars
            .iter()
            .map(|(key, value)| (key.to_string(), OsString::from(value)))
            .collect();
        os_user_name_with(windows, |name| vars.get(name).cloned())
    }

    #[test]
    fn windows_prefers_username_then_profile_folder() {
        assert_eq!(
            resolve(
                true,
                &[("USERNAME", "Ada"), ("USERPROFILE", r"C:\Users\Other"),]
            ),
            "Ada"
        );
        assert_eq!(resolve(true, &[("USERPROFILE", r"C:\Users\Ada")]), "Ada");
        assert_eq!(resolve(true, &[("HOME", r"C:\Users\FromHome")]), "FromHome");
    }

    #[test]
    fn unix_prefers_user_then_logname_then_home() {
        assert_eq!(
            resolve(
                false,
                &[("USER", "ada"), ("LOGNAME", "other"), ("HOME", "/home/x")]
            ),
            "ada"
        );
        assert_eq!(resolve(false, &[("LOGNAME", "ada")]), "ada");
        assert_eq!(resolve(false, &[("HOME", "/home/ada")]), "ada");
    }

    #[test]
    fn blank_candidates_are_skipped() {
        assert_eq!(
            resolve(
                true,
                &[("USERNAME", "   "), ("USERPROFILE", r"C:\Users\Ada")]
            ),
            "Ada"
        );
        assert_eq!(resolve(false, &[("USER", "\n"), ("LOGNAME", "ok")]), "ok");
    }

    #[test]
    fn no_identity_falls_back_to_local() {
        assert_eq!(resolve(true, &[]), FALLBACK_NAME);
        assert_eq!(resolve(false, &[("HOME", "")]), FALLBACK_NAME);
    }

    #[test]
    fn environment_names_are_trimmed_and_bounded() {
        let long = resolve(true, &[("USERNAME", &"é".repeat(1000))]);
        assert_eq!(long.chars().count(), OS_NAME_MAX_CHARS);
        assert_eq!(resolve(true, &[("USERNAME", "  Ada  ")]), "Ada");
    }

    #[test]
    fn override_wins_and_empty_override_falls_back() {
        assert_eq!(display_name(Some("  Chief  ")), "Chief");
        assert_eq!(display_name(Some("")), os_user_name());
        assert_eq!(display_name(None), os_user_name());
    }

    #[test]
    fn initials_take_two_words_and_survive_unicode() {
        assert_eq!(initials("Ada Lovelace"), "AL");
        assert_eq!(initials("ada"), "A");
        assert_eq!(initials("  şule  "), "Ş");
        assert_eq!(initials(""), "?");
        assert_eq!(initials("   "), "?");
    }

    #[test]
    fn avatar_paths_stay_inside_the_profile_folder() {
        let dir = Path::new("/data");
        assert_eq!(
            avatar_path(dir, Some("avatar.png")),
            Some(PathBuf::from("/data/profile/avatar.png"))
        );
        for bad in [
            "",
            "  ",
            "../secret",
            r"..\secret",
            "C:evil.png",
            "/abs.png",
            ".",
            "..",
        ] {
            assert_eq!(avatar_path(dir, Some(bad)), None, "{bad:?}");
        }
        assert_eq!(avatar_path(dir, None), None);
    }
}
