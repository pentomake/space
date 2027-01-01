use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use futures::TryStreamExt as _;
use gpui::{
    AnyElement, BackgroundExecutor, Image, ImageFormat, SharedString, Size, div, prelude::*, px,
};

use crate::state::EngineHandle;
use crate::theme::ink;
use space_rpc::methods;

pub const MAX_ATTACHMENT_BYTES: u64 = 24 * 1024 * 1024;

pub const UPLOAD_CHUNK_B64_CHARS: usize = 680_000;

const MAX_READ_CHUNKS: usize = 1_000;

pub const ATTACHMENT_ONLY_TEXT: &str = "See the attached image(s).";

pub const FILE_ATTACHMENT_ONLY_TEXT: &str = "See the attached file(s).";

pub fn is_attachment_only_text(text: &str) -> bool {
    text == ATTACHMENT_ONLY_TEXT || text == FILE_ATTACHMENT_ONLY_TEXT
}

pub fn attachment_only_text(paths: &[String]) -> &'static str {
    if paths.iter().all(|path| is_image_path(path)) {
        ATTACHMENT_ONLY_TEXT
    } else {
        FILE_ATTACHMENT_ONLY_TEXT
    }
}

pub fn is_image_path(path: &str) -> bool {
    format_by_extension(Path::new(path)).is_some()
}

pub use space_proto::attachment_mentions::attachment_display_name;

pub fn chip_names_attachment(
    mention: &space_proto::attachment_mentions::AttachmentMention,
    path: &str,
) -> bool {
    mention.names_attachment(path)
}

pub fn pair_with_chips(text: &str, attachments: &mut [StagedAttachment]) {
    let chips = space_proto::attachment_mentions::attachment_mentions(text);
    for att in attachments {
        att.mention = chips
            .iter()
            .find(|chip| chip_names_attachment(chip, &att.name))
            .map(|chip| chip.index);
    }
}

pub fn unchipped_attachments<'a>(text: &str, paths: &'a [String]) -> Vec<&'a String> {
    let mentions = space_proto::attachment_mentions::attachment_mentions(text);
    paths
        .iter()
        .filter(|path| {
            !mentions
                .iter()
                .any(|mention| chip_names_attachment(mention, path))
        })
        .collect()
}

pub fn with_attachments(text: &str, paths: &[String]) -> String {
    if paths.is_empty() {
        return text.to_string();
    }
    let refs: Vec<String> = paths.iter().map(|p| format!("- {p}")).collect();
    let body = if text.is_empty() {
        attachment_only_text(paths)
    } else {
        text
    };
    format!(
        "{body}\n\nAttached images (local files — open them to view):\n{}",
        refs.join("\n")
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserImageAttachment {
    pub appshot: Option<crate::appshots::AppshotPresentation>,
    pub id: String,
    pub path: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedUserMessage {
    pub text: String,
    pub attachments: Vec<UserImageAttachment>,
}

fn name_from_path(path: &str) -> String {
    let name = path
        .rsplit(['/', '\\'])
        .next()
        .map(str::trim)
        .unwrap_or_default();
    if name.is_empty() {
        "image".to_string()
    } else {
        name.to_string()
    }
}

fn find_refs_marker(content: &str) -> Option<(usize, usize)> {
    let lower = content.to_ascii_lowercase();
    let needle = "\n\nattached images (local files";
    let mut from = 0usize;
    while let Some(rel) = lower[from..].find(needle) {
        let gap = from + rel;
        let line_start = gap + 2;
        let line_end = content[line_start..]
            .find('\n')
            .map(|p| line_start + p)
            .unwrap_or(content.len());
        let line = content[line_start..line_end].trim_end_matches('\r');
        if line.ends_with("):") {
            let refs_start = (line_end + 1).min(content.len());
            return Some((gap, refs_start));
        }
        from = line_start;
    }
    None
}

pub fn parse_user_message_images(content: &str) -> ParsedUserMessage {
    let Some((body_end, refs_start)) = find_refs_marker(content) else {
        return ParsedUserMessage {
            text: content.to_string(),
            attachments: Vec::new(),
        };
    };
    let body = crate::appshots::strip_context_for_display(content[..body_end].trim_end());
    let presentations = crate::appshots::presentations(content);
    let attachments: Vec<UserImageAttachment> = content[refs_start..]
        .lines()
        .filter_map(|line| {
            let path = line.trim_start().strip_prefix("- ")?.trim();
            (!path.is_empty()).then(|| path.to_string())
        })
        .enumerate()
        .map(|(index, path)| UserImageAttachment {
            appshot: presentations.get(&path).cloned(),
            id: format!("{index}:{path}"),
            name: name_from_path(&path),
            path,
        })
        .collect();
    if attachments.is_empty() {
        return ParsedUserMessage {
            text: content.to_string(),
            attachments,
        };
    }
    ParsedUserMessage {
        text: if is_attachment_only_text(body.trim()) {
            String::new()
        } else {
            body.to_string()
        },
        attachments,
    }
}

pub fn user_message_rail_text(content: &str) -> String {
    let parsed = parse_user_message_images(content);
    if !parsed.text.trim().is_empty() {
        return parsed.text;
    }
    let kind = if parsed
        .attachments
        .iter()
        .all(|att| is_image_path(&att.path))
    {
        "image"
    } else {
        "file"
    };
    match parsed.attachments.len() {
        0 => content.to_string(),
        1 => format!("Attached {kind}"),
        n => format!("{n} attached {kind}s"),
    }
}

#[derive(Clone)]
pub enum AttachmentContent {
    Image(Arc<Image>),
    File(Arc<Vec<u8>>),
}

#[derive(Clone)]
pub struct StagedAttachment {
    pub id: String,

    pub name: String,
    pub content: AttachmentContent,

    pub mention: Option<u32>,
}

impl StagedAttachment {
    pub fn bytes(&self) -> &[u8] {
        match &self.content {
            AttachmentContent::Image(image) => &image.bytes,
            AttachmentContent::File(bytes) => bytes,
        }
    }

    pub fn image(&self) -> Option<&Arc<Image>> {
        match &self.content {
            AttachmentContent::Image(image) => Some(image),
            AttachmentContent::File(_) => None,
        }
    }

    fn new(name: String, content: AttachmentContent) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            name,
            content,
            mention: None,
        }
    }

    fn from_image(name: String, image: Image) -> Self {
        Self::new(name, AttachmentContent::Image(Arc::new(image)))
    }

    fn from_file(name: &str, bytes: Vec<u8>) -> Self {
        let name = name.replace(['\r', '\n'], "_");
        Self::new(name, AttachmentContent::File(Arc::new(bytes)))
    }
}

pub fn format_by_extension(path: &Path) -> Option<ImageFormat> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" => Some(ImageFormat::Png),
        "jpg" | "jpeg" => Some(ImageFormat::Jpeg),
        "gif" => Some(ImageFormat::Gif),
        "webp" => Some(ImageFormat::Webp),
        "svg" => Some(ImageFormat::Svg),
        "bmp" => Some(ImageFormat::Bmp),
        "tif" | "tiff" => Some(ImageFormat::Tiff),
        _ => None,
    }
}

pub fn ensure_extension(name: &str, format: ImageFormat) -> String {
    let has_ext = name
        .rsplit_once('.')
        .map(|(stem, ext)| {
            !stem.is_empty()
                && (2..=5).contains(&ext.len())
                && ext.chars().all(|c| c.is_ascii_alphanumeric())
        })
        .unwrap_or(false);
    if has_ext {
        name.to_string()
    } else {
        format!("{name}.{}", format.extension())
    }
}

pub fn stage_file(path: &Path) -> Result<StagedAttachment, String> {
    if format_by_extension(path).is_none() {
        return stage_plain_file(path);
    }
    let mut staged = stage_file_verbatim(path)?;
    if let Some(image) = staged
        .image()
        .filter(|image| image.format == ImageFormat::Bmp)
    {
        let png =
            bmp_to_png(image).map_err(|_| format!("{} is not a valid image.", staged.name))?;
        staged.content = AttachmentContent::Image(Arc::new(png));
        staged.name = Path::new(&staged.name)
            .with_extension("png")
            .to_string_lossy()
            .into_owned();
    }
    Ok(staged)
}

fn read_regular_file(path: &Path, name: &str) -> Result<Vec<u8>, String> {
    let meta = std::fs::metadata(path).map_err(|_| format!("{name} could not be read."))?;
    if !meta.is_file() {
        return Err(format!("{name} is not a file."));
    }
    if meta.len() > MAX_ATTACHMENT_BYTES {
        return Err(format!("{name} is too large (24 MB max)."));
    }
    std::fs::read(path).map_err(|_| format!("{name} could not be read."))
}

fn file_name(path: &Path, fallback: &str) -> String {
    path.file_name().map_or_else(
        || fallback.to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

pub fn stage_file_verbatim(path: &Path) -> Result<StagedAttachment, String> {
    let name = file_name(path, "image");
    let Some(format) = format_by_extension(path) else {
        return Err(format!("{name} is not a supported image."));
    };
    let bytes = read_regular_file(path, &name)?;
    Ok(StagedAttachment::from_image(
        ensure_extension(&name, format),
        Image::from_bytes(format, bytes),
    ))
}

fn stage_plain_file(path: &Path) -> Result<StagedAttachment, String> {
    let name = file_name(path, "file");
    let bytes = read_regular_file(path, &name)?;
    Ok(StagedAttachment::from_file(&name, bytes))
}

pub fn stage_clipboard_image(image: Image) -> StagedAttachment {
    let image = if image.format == ImageFormat::Bmp
        && let Ok(png) = bmp_to_png(&image)
    {
        png
    } else {
        image
    };
    StagedAttachment::from_image(ensure_extension("image", image.format), image)
}

fn bmp_to_png(bmp: &Image) -> Result<Image, String> {
    let decoded = image::load_from_memory_with_format(&bmp.bytes, image::ImageFormat::Bmp)
        .map_err(|e| e.to_string())?;
    let mut png = std::io::Cursor::new(Vec::new());
    decoded
        .write_to(&mut png, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    Ok(Image::from_bytes(ImageFormat::Png, png.into_inner()))
}

pub fn stage_png_bytes(name: String, bytes: Vec<u8>) -> StagedAttachment {
    StagedAttachment::from_image(
        ensure_extension(&name, ImageFormat::Png),
        Image::from_bytes(ImageFormat::Png, bytes),
    )
}

const FIRST_CHUNK_TIMEOUT: Duration = Duration::from_secs(90);
const CHUNK_TIMEOUT: Duration = Duration::from_secs(30);
const COMMIT_TIMEOUT: Duration = Duration::from_secs(150);
const READ_CHUNK_TIMEOUT: Duration = Duration::from_secs(20);

pub(crate) async fn call_with_timeout(
    engine: &EngineHandle,
    executor: &BackgroundExecutor,
    method: &str,
    params: serde_json::Value,
    timeout: Duration,
) -> Result<serde_json::Value, String> {
    let call = engine.client().call(method, params);
    let timer = executor.timer(timeout);
    futures::pin_mut!(call);
    match futures::future::select(call, timer).await {
        futures::future::Either::Left((result, _)) => result.map_err(|e| e.to_string()),
        futures::future::Either::Right(_) => Err(format!("{method} timed out")),
    }
}

const UPLOAD_CONCURRENCY: usize = 3;

fn attachment_deadline(n_chunks: usize) -> Duration {
    Duration::from_secs((120 + 15 * n_chunks as u64).min(900))
}

fn chunk_ranges(b64_len: usize) -> Vec<(u64, std::ops::Range<usize>)> {
    let mut ranges = Vec::new();
    let mut start = 0usize;
    let mut seq = 0u64;
    loop {
        let end = (start + UPLOAD_CHUNK_B64_CHARS).min(b64_len);
        ranges.push((seq, start..end));
        start = end;
        seq += 1;
        if start >= b64_len {
            break;
        }
    }
    ranges
}

pub async fn upload_attachment(
    engine: &EngineHandle,
    executor: &BackgroundExecutor,
    upload_id: &str,
    attachment: &StagedAttachment,
    progress: Option<Arc<std::sync::atomic::AtomicU64>>,
) -> Result<String, String> {
    let b64 = BASE64.encode(attachment.bytes());
    let ranges = chunk_ranges(b64.len());
    let deadline = executor.timer(attachment_deadline(ranges.len()));
    let upload = async {
        futures::stream::iter(ranges.iter().cloned().map(Ok::<_, String>))
            .try_for_each_concurrent(UPLOAD_CONCURRENCY, |(seq, range)| {
                let progress = progress.clone();
                let upload_id = &upload_id;
                let b64 = &b64;
                async move {
                    let params = serde_json::json!({
                        "uploadId": upload_id,
                        "seq": seq,
                        "data": &b64[range.clone()],
                    });

                    let timeout = if seq < UPLOAD_CONCURRENCY as u64 {
                        FIRST_CHUNK_TIMEOUT
                    } else {
                        CHUNK_TIMEOUT
                    };

                    let mut attempt = 0u32;
                    loop {
                        match call_with_timeout(
                            engine,
                            executor,
                            methods::UPLOAD_CHUNK,
                            params.clone(),
                            timeout,
                        )
                        .await
                        {
                            Ok(_) => break,
                            Err(err) if attempt < 2 => {
                                attempt += 1;

                                tracing::warn!(error = %err, seq, attempt, "upload chunk retry");

                                executor
                                    .timer(Duration::from_millis(50 * (attempt as u64) * (seq + 1)))
                                    .await;
                            }
                            Err(err) => return Err(err),
                        }
                    }
                    if let Some(progress) = &progress {
                        progress.fetch_add(
                            (range.len() * 3 / 4) as u64,
                            std::sync::atomic::Ordering::Relaxed,
                        );
                    }
                    Ok(())
                }
            })
            .await?;
        let params = serde_json::json!({ "uploadId": upload_id, "fileName": attachment.name });
        let reply = call_with_timeout(
            engine,
            executor,
            methods::UPLOAD_COMMIT,
            params,
            COMMIT_TIMEOUT,
        )
        .await?;
        reply
            .get("path")
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .ok_or_else(|| "upload commit returned no path".to_string())
    };
    futures::pin_mut!(upload);
    match futures::future::select(upload, deadline).await {
        futures::future::Either::Left((result, _)) => result,
        futures::future::Either::Right(_) => Err(format!(
            "attachment upload exceeded {}s",
            attachment_deadline(ranges.len()).as_secs()
        )),
    }
}

pub struct LoadedAttachmentImage {
    pub name: String,
    pub image: Arc<Image>,
}

pub(crate) async fn read_attachment_bytes(
    engine: &EngineHandle,
    executor: &BackgroundExecutor,
    path: &str,
    expected_raster_mime: Option<&str>,
) -> Option<(String, String, Vec<u8>)> {
    read_chunks(
        engine,
        executor,
        methods::READ_ATTACHMENT_CHUNK,
        serde_json::json!({ "path": path }),
        expected_raster_mime,
    )
    .await
}

async fn read_chunks(
    engine: &EngineHandle,
    executor: &BackgroundExecutor,
    method: &str,
    request: serde_json::Value,
    expected_raster_mime: Option<&str>,
) -> Option<(String, String, Vec<u8>)> {
    let mut name = String::new();
    let mut mime = String::new();
    let mut b64 = String::new();
    let mut offset = 0u64;
    let mut done = false;
    for _ in 0..MAX_READ_CHUNKS {
        let mut params = request.clone();
        params["offset"] = offset.into();
        let chunk = call_with_timeout(engine, executor, method, params, READ_CHUNK_TIMEOUT)
            .await
            .ok()?;
        name = chunk.get("name")?.as_str()?.to_string();
        mime = chunk.get("mimeType")?.as_str()?.to_string();
        if expected_raster_mime.is_some_and(|expected| expected != mime) {
            return None;
        }
        let data = chunk.get("data")?.as_str()?;
        if b64.len().saturating_add(data.len()) > (MAX_ATTACHMENT_BYTES as usize).div_ceil(3) * 4 {
            return None;
        }
        b64.push_str(data);
        done = chunk.get("done")?.as_bool()?;
        if done {
            break;
        }
        let next = chunk.get("nextOffset")?.as_u64()?;
        if next <= offset {
            return None;
        }
        offset = next;
    }
    if !done {
        return None;
    }

    let bytes = executor
        .spawn(async move { BASE64.decode(b64.as_bytes()).ok() })
        .await?;
    Some((name, mime, bytes))
}

pub async fn read_attachment_file(
    engine: &EngineHandle,
    executor: &BackgroundExecutor,
    path: &str,
) -> Option<StagedAttachment> {
    let (name, _, bytes) = read_attachment_bytes(engine, executor, path, None).await?;
    Some(StagedAttachment::from_file(
        attachment_display_name(&name),
        bytes,
    ))
}

pub async fn read_attachment_image(
    engine: &EngineHandle,
    executor: &BackgroundExecutor,
    path: &str,
    expected_raster_mime: Option<&str>,
) -> Option<LoadedAttachmentImage> {
    let (name, mime, bytes) =
        read_attachment_bytes(engine, executor, path, expected_raster_mime).await?;
    if bytes.is_empty() {
        return None;
    }
    let image = if let Some(expected) = expected_raster_mime {
        decode_raster(executor, bytes, &mime, expected).await?
    } else {
        let format = ImageFormat::from_mime_type(&mime).unwrap_or(ImageFormat::Png);
        Arc::new(Image::from_bytes(format, bytes))
    };
    Some(LoadedAttachmentImage {
        name: if name.is_empty() {
            name_from_path(path)
        } else {
            name
        },
        image,
    })
}

pub(crate) async fn read_chat_image(
    engine: &EngineHandle,
    executor: &BackgroundExecutor,
    chat_id: &str,
    path: &str,
    expected: &str,
) -> Option<LoadedAttachmentImage> {
    let (name, mime, bytes) =
        read_chat_image_bytes(engine, executor, chat_id, path, expected).await?;
    if bytes.is_empty() {
        return None;
    }
    Some(LoadedAttachmentImage {
        image: decode_raster(executor, bytes, &mime, expected).await?,
        name: if name.is_empty() {
            name_from_path(path)
        } else {
            name
        },
    })
}

pub(crate) async fn read_chat_image_bytes(
    engine: &EngineHandle,
    executor: &BackgroundExecutor,
    chat_id: &str,
    path: &str,
    expected: &str,
) -> Option<(String, String, Vec<u8>)> {
    read_chunks(
        engine,
        executor,
        methods::READ_CHAT_IMAGE_CHUNK,
        serde_json::json!({ "chatId": chat_id, "path": path }),
        Some(expected),
    )
    .await
}

async fn decode_raster(
    executor: &BackgroundExecutor,
    bytes: Vec<u8>,
    mime: &str,
    expected: &str,
) -> Option<Arc<Image>> {
    if expected != mime
        || !matches!(
            mime,
            "image/png" | "image/jpeg" | "image/webp" | "image/gif"
        )
    {
        return None;
    }
    let expected = expected.to_owned();
    executor
        .spawn(async move {
            crate::image_media::decode_generated_image(
                bytes,
                &expected,
                MAX_ATTACHMENT_BYTES as usize,
            )
            .ok()
            .map(|media| media.image)
        })
        .await
}

pub(crate) fn queue_thumbnail_image(source: &Image) -> Option<Arc<Image>> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(source.bytes.as_slice()))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let thumb = reader.decode().ok()?.thumbnail(160, 112);
    let mut bytes = std::io::Cursor::new(Vec::new());
    thumb.write_to(&mut bytes, image::ImageFormat::Png).ok()?;
    Some(Arc::new(Image::from_bytes(
        ImageFormat::Png,
        bytes.into_inner(),
    )))
}

#[derive(Clone)]
pub struct CachedAttachmentImage {
    pub name: SharedString,
    pub image: Arc<Image>,
}

#[derive(Clone)]
pub enum AttachmentSnapshot {
    Loading,
    Loaded(CachedAttachmentImage),

    Error { retry_in: Duration },
}

enum CacheEntry {
    Loading {
        attempts: u32,
    },
    Loaded {
        image: CachedAttachmentImage,
        bytes: usize,
        last_used: u64,
    },
    Error {
        attempts: u32,
        at: Instant,
    },
}

fn retry_delay(attempts: u32) -> Duration {
    Duration::from_millis((2_000u64 << attempts.min(3)).min(15_000))
}

const IMAGE_CACHE_BUDGET_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct AttachmentKey {
    device: String,
    path: String,
    raster_mime: Option<String>,

    chat: Option<String>,
}

impl AttachmentKey {
    pub(crate) fn new(device: &str, path: &str, mime: Option<&str>) -> Self {
        Self {
            device: device.into(),
            path: path.into(),
            raster_mime: mime.map(str::to_owned),
            chat: None,
        }
    }

    pub(crate) fn chat_image(device: &str, chat: &str, path: &str, mime: &str) -> Self {
        Self {
            chat: Some(chat.into()),
            ..Self::new(device, path, Some(mime))
        }
    }
}

#[derive(Default)]
struct ImageCache {
    map: HashMap<AttachmentKey, CacheEntry>,

    tick: u64,
    loaded_bytes: usize,
    generated_bytes: usize,

    pending_free: Vec<Arc<Image>>,
}

impl ImageCache {
    fn insert_loaded(&mut self, key: AttachmentKey, image: CachedAttachmentImage) {
        let pixels = crate::appshots::png_dimensions(&image.image.bytes)
            .map_or(0, |(w, h)| (w as usize).saturating_mul(h as usize));
        let bytes = image
            .image
            .bytes
            .len()
            .saturating_add(pixels.saturating_mul(8));
        let generated = key.raster_mime.is_some();
        self.tick += 1;
        if let Some(CacheEntry::Loaded { image, bytes, .. }) = self.map.insert(
            key.clone(),
            CacheEntry::Loaded {
                image,
                bytes,
                last_used: self.tick,
            },
        ) {
            self.loaded_bytes = self.loaded_bytes.saturating_sub(bytes);
            if generated {
                self.generated_bytes = self.generated_bytes.saturating_sub(bytes);
            }
            self.pending_free.push(image.image);
        }
        self.loaded_bytes = self.loaded_bytes.saturating_add(bytes);
        if generated {
            self.generated_bytes = self.generated_bytes.saturating_add(bytes);
        }
        let shielded = protected().lock().unwrap().clone();

        while (if generated {
            self.generated_bytes
        } else {
            self.loaded_bytes.saturating_sub(self.generated_bytes)
        }) > IMAGE_CACHE_BUDGET_BYTES
        {
            let oldest = self
                .map
                .iter()
                .filter(|(k, _)| {
                    **k != key
                        && k.raster_mime.is_some() == generated
                        && (k.raster_mime.is_some()
                            || !shielded.contains(&(k.device.clone(), k.path.clone())))
                })
                .filter_map(|(k, e)| match e {
                    CacheEntry::Loaded { last_used, .. } => Some((*last_used, k.clone())),
                    _ => None,
                })
                .min_by_key(|(tick, _)| *tick);
            let Some((_, evict_key)) = oldest else { break };
            if let Some(CacheEntry::Loaded { image, bytes, .. }) = self.map.remove(&evict_key) {
                self.loaded_bytes = self.loaded_bytes.saturating_sub(bytes);
                if generated {
                    self.generated_bytes = self.generated_bytes.saturating_sub(bytes);
                }
                self.pending_free.push(image.image);
            }
        }
    }
}

fn cache() -> &'static Mutex<ImageCache> {
    static CACHE: OnceLock<Mutex<ImageCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(ImageCache::default()))
}

fn protected() -> &'static Mutex<std::collections::HashSet<(String, String)>> {
    static PROTECTED: OnceLock<Mutex<std::collections::HashSet<(String, String)>>> =
        OnceLock::new();
    PROTECTED.get_or_init(|| Mutex::new(std::collections::HashSet::new()))
}

pub fn protect_attachments(keys: std::collections::HashSet<(String, String)>) {
    *protected().lock().unwrap() = keys;
}

fn key(device_id: &str, path: &str) -> AttachmentKey {
    AttachmentKey::new(device_id, path, None)
}

pub fn attachment_snapshot(device_id: &str, path: &str) -> AttachmentSnapshot {
    attachment_snapshot_for(&key(device_id, path))
}

pub(crate) fn attachment_snapshot_for(source: &AttachmentKey) -> AttachmentSnapshot {
    let (device_id, path) = (source.device.as_str(), source.path.as_str());
    let mut cache = cache().lock().unwrap();
    let tick = {
        cache.tick += 1;
        cache.tick
    };
    match cache.map.get_mut(source) {
        Some(CacheEntry::Loaded {
            image, last_used, ..
        }) => {
            *last_used = tick;
            AttachmentSnapshot::Loaded(image.clone())
        }
        Some(CacheEntry::Error { attempts, at }) => AttachmentSnapshot::Error {
            retry_in: retry_delay(attempts.saturating_sub(1)).saturating_sub(at.elapsed()),
        },
        Some(CacheEntry::Loading { .. }) => AttachmentSnapshot::Loading,
        None => {
            if let Some(image) = source
                .raster_mime
                .is_none()
                .then(|| upload_alias_id8(path))
                .flatten()
                .and_then(|id8| match cache.map.get(&alias_key(device_id, &id8)) {
                    Some(CacheEntry::Loaded { image, .. }) => Some(image.clone()),
                    _ => None,
                })
            {
                cache.insert_loaded(key(device_id, path), image.clone());
                return AttachmentSnapshot::Loaded(image);
            }
            AttachmentSnapshot::Loading
        }
    }
}

fn upload_alias_id8(path: &str) -> Option<String> {
    let base = std::path::Path::new(path).file_name()?.to_str()?;
    let (id8, _) = base.split_at_checked(8)?;
    (base.as_bytes().get(8) == Some(&b'-') && id8.bytes().all(|b| b.is_ascii_alphanumeric()))
        .then(|| id8.to_string())
}

fn alias_key(device_id: &str, id8: &str) -> AttachmentKey {
    key(device_id, &format!("upload-alias://{id8}"))
}

pub fn seed_attachment_alias(device_id: &str, upload_id: &str, name: &str, image: Arc<Image>) {
    let id8: String = upload_id.chars().take(8).collect();
    let source = alias_key(device_id, &id8);
    store_loaded_for(&source, name.to_string().into(), image);
}

pub fn flush_evicted(mut window: Option<&mut gpui::Window>, cx: &mut gpui::App) {
    let evicted = std::mem::take(&mut cache().lock().unwrap().pending_free);
    for image in evicted {
        gpui::ImageSource::Image(image).evict(window.as_deref_mut(), cx);
    }
}

pub fn begin_load(device_id: &str, path: &str) -> bool {
    begin_load_for(&key(device_id, path))
}

pub(crate) fn begin_load_for(source: &AttachmentKey) -> bool {
    let mut cache = cache().lock().unwrap();
    let entry = cache.map.entry(source.clone());
    match entry {
        std::collections::hash_map::Entry::Vacant(v) => {
            v.insert(CacheEntry::Loading { attempts: 0 });
            true
        }
        std::collections::hash_map::Entry::Occupied(mut o) => match o.get() {
            CacheEntry::Error { attempts, at }
                if at.elapsed() >= retry_delay(attempts.saturating_sub(1)) =>
            {
                let attempts = *attempts;
                o.insert(CacheEntry::Loading { attempts });
                true
            }
            _ => false,
        },
    }
}

pub(crate) struct AttachmentLoadGuard(pub AttachmentKey);

impl Drop for AttachmentLoadGuard {
    fn drop(&mut self) {
        let mut cache = cache().lock().unwrap();
        if let Some(entry @ CacheEntry::Loading { .. }) = cache.map.get_mut(&self.0) {
            let CacheEntry::Loading { attempts } = entry else {
                unreachable!()
            };
            *entry = CacheEntry::Error {
                attempts: attempts.saturating_add(1),
                at: Instant::now(),
            };
        }
    }
}

pub fn store_loaded(device_id: &str, path: &str, name: SharedString, image: Arc<Image>) {
    store_loaded_for(&key(device_id, path), name, image);
}

pub(crate) fn store_loaded_for(source: &AttachmentKey, name: SharedString, image: Arc<Image>) {
    cache()
        .lock()
        .unwrap()
        .insert_loaded(source.clone(), CachedAttachmentImage { name, image });
}

pub fn store_error(device_id: &str, path: &str) {
    store_error_for(&key(device_id, path));
}

pub(crate) fn store_error_for(source: &AttachmentKey) {
    let mut cache = cache().lock().unwrap();
    let attempts = match cache.map.get(source) {
        Some(CacheEntry::Loading { attempts }) => attempts + 1,
        Some(CacheEntry::Error { attempts, .. }) => *attempts,
        _ => 1,
    };
    cache.map.insert(
        source.clone(),
        CacheEntry::Error {
            attempts,
            at: Instant::now(),
        },
    );
}

pub fn seed_attachment(device_id: &str, path: &str, name: &str, image: Arc<Image>) {
    store_loaded(device_id, path, name.to_string().into(), image);
}

pub fn seed_staged(device_id: &str, path: &str, att: &StagedAttachment) {
    if let Some(image) = att.image() {
        seed_attachment(device_id, path, &att.name, image.clone());
    }
}

pub fn seed_staged_alias(device_id: &str, upload_id: &str, att: &StagedAttachment) {
    if let Some(image) = att.image() {
        seed_attachment_alias(device_id, upload_id, &att.name, image.clone());
    }
}

#[derive(Clone)]
pub struct PreviewImage {
    pub name: SharedString,
    pub image: Arc<Image>,
    pub(crate) viewer: crate::image_viewer::ImageView,

    pub(crate) plate: Option<gpui::Hsla>,
}

impl PreviewImage {
    pub fn new(name: impl Into<SharedString>, image: Arc<Image>) -> Self {
        Self {
            name: name.into(),
            image,
            viewer: Default::default(),
            plate: None,
        }
    }

    pub(crate) fn with_plate(mut self, plate: gpui::Hsla) -> Self {
        self.plate = Some(plate);
        self
    }
}

pub fn lightbox(
    window: &mut gpui::Window,
    preview: &PreviewImage,
    focus: &gpui::FocusHandle,
    on_close: impl Fn(&mut gpui::Window, &mut gpui::App) + 'static,
    cx: &mut gpui::App,
) -> AnyElement {
    lightbox_with_size(window, preview, focus, None, on_close, cx)
}

pub(crate) fn lightbox_with_size(
    window: &mut gpui::Window,
    preview: &PreviewImage,
    focus: &gpui::FocusHandle,
    natural_size: Option<Size<gpui::Pixels>>,
    on_close: impl Fn(&mut gpui::Window, &mut gpui::App) + 'static,
    cx: &mut gpui::App,
) -> AnyElement {
    let viewport = window.viewport_size();
    let max_h = px(f32::from(viewport.height) * 0.85);
    let max_w = px(f32::from(viewport.width) * 0.9);
    let natural_size = natural_size.or_else(|| {
        preview
            .image
            .clone()
            .use_render_image(window, cx)
            .map(|image| {
                let dimensions = image.size(0);
                gpui::size(
                    px(dimensions.width.0 as f32),
                    px(dimensions.height.0 as f32),
                )
            })
    });
    let content = match natural_size {
        Some(natural) => preview.viewer.render(
            preview.image.clone(),
            natural,
            None,
            preview.plate,
            window,
            cx,
        ),
        None => div()
            .text_color(ink(0.6))
            .child("Loading image…")
            .into_any_element(),
    };
    let on_close = std::rc::Rc::new(on_close);
    let close_on_key = on_close.clone();
    let press_state = preview.viewer.clone();
    let click_state = preview.viewer.clone();
    gpui::deferred(
        gpui::anchored()
            .position(gpui::point(px(0.0), px(0.0)))
            .child(
                div()
                    .id("attachment-lightbox")
                    .occlude()
                    .track_focus(focus)
                    .w(viewport.width)
                    .h(viewport.height)
                    .bg(crate::popover::scrim_alpha(0.7))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(12.0))
                    .on_key_down(move |event: &gpui::KeyDownEvent, window, cx| {
                        if event.keystroke.key == "escape" {
                            cx.stop_propagation();
                            close_on_key(window, cx);
                        }
                    })
                    .capture_any_mouse_down(move |event, _, _| {
                        if event.button == gpui::MouseButton::Left {
                            press_state.begin_click();
                        }
                    })
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        if !click_state.dragged() {
                            on_close(window, cx);
                        }
                    })
                    .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                    .child(div().w(max_w).h(max_h).child(content))
                    .child(
                        div()
                            .max_w(max_w)
                            .overflow_hidden()
                            .text_size(crate::typography::ui_rems(11.0))
                            .text_color(ink(0.45))
                            .child(preview.name.clone()),
                    ),
            ),
    )
    .priority(3)
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appshot_cards_follow_their_exact_image_reference() {
        let shot = crate::appshots::tests::shot();
        let paths = HashMap::from([(shot.screenshot.id.clone(), "/remote/a & b.png".to_string())]);
        let body = crate::appshots::with_appshots("Look here", &[shot], &paths);
        let message = with_attachments(
            &body,
            &["/remote/ordinary.png".into(), "/remote/a & b.png".into()],
        );
        let parsed = parse_user_message_images(&message);
        assert_eq!(parsed.text, "Look here");
        assert!(parsed.attachments[0].appshot.is_none());
        let appshot = parsed.attachments[1].appshot.as_ref().unwrap();
        assert_eq!(appshot.app_name, "Safari & Notes");
        assert_eq!(appshot.title(), "A \"window\"");
    }

    #[test]
    fn duplicate_or_invalid_appshot_metadata_stays_an_ordinary_attachment() {
        let body = format!(
            "Question\n\n{}\n<appshot app=\"One\" image=\"/a.png\">private text</appshot><appshot app=\"Two\" image=\"/a.png\">other text</appshot>",
            crate::appshots::CONTEXT_MARKER
        );
        let parsed = parse_user_message_images(&with_attachments(&body, &["/a.png".into()]));
        assert!(parsed.attachments[0].appshot.is_none());
        assert_eq!(parsed.text, "Question");
    }

    #[test]
    fn queue_images_have_a_small_retained_pixel_budget() {
        let source = image::DynamicImage::new_rgba8(2400, 1600);
        let mut bytes = std::io::Cursor::new(Vec::new());
        source
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        let source = Image::from_bytes(ImageFormat::Png, bytes.into_inner());
        let thumbnail = queue_thumbnail_image(&source).unwrap();
        let (width, height) = crate::appshots::png_dimensions(&thumbnail.bytes).unwrap();
        assert!(width <= 160 && height <= 112);
        assert!(thumbnail.bytes.len() < 160 * 112 * 4);
    }

    #[test]
    fn any_regular_file_stages_with_its_exact_bytes() {
        let dir = tempfile::tempdir().unwrap();
        for (name, bytes) in [
            ("notes.md", &b"# notes\n"[..]),
            ("archive.tar.gz", &[0x1f, 0x8b, 0, 0xff][..]),
            ("LICENSE", b"MIT"),
            ("empty.txt", b""),
        ] {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            let staged = stage_file(&path).unwrap();
            assert_eq!(staged.name, name);
            assert_eq!(staged.bytes(), bytes);
            assert!(staged.image().is_none());
        }

        let png = dir.path().join("a.png");
        std::fs::write(&png, b"not decoded here").unwrap();
        assert!(stage_file(&png).unwrap().image().is_some());
    }

    #[test]
    fn folders_and_oversize_files_are_refused_with_a_message() {
        let dir = tempfile::tempdir().unwrap();
        assert!(stage_file(dir.path()).err().unwrap().contains("not a file"));
        let large = dir.path().join("large.bin");
        std::fs::File::create(&large)
            .unwrap()
            .set_len(MAX_ATTACHMENT_BYTES + 1)
            .unwrap();
        assert!(stage_file(&large).err().unwrap().contains("too large"));
        assert!(stage_file(&dir.path().join("missing.md")).is_err());
    }

    #[test]
    fn a_staged_name_cannot_add_attachment_lines() {
        let staged = StagedAttachment::from_file("a\n- injected.md", Vec::new());
        assert_eq!(staged.name, "a_- injected.md");
    }

    #[test]
    fn file_attachments_round_trip_with_their_own_placeholder() {
        let only_files = with_attachments("", &["/uploads/ab12cd34-notes.md".to_string()]);
        assert!(only_files.starts_with(FILE_ATTACHMENT_ONLY_TEXT));
        let parsed = parse_user_message_images(&only_files);
        assert_eq!(parsed.text, "");
        assert_eq!(parsed.attachments[0].path, "/uploads/ab12cd34-notes.md");
        assert_eq!(user_message_rail_text(&only_files), "Attached file");

        let mixed = with_attachments("", &["/a/cat.png".to_string(), "/a/notes.md".to_string()]);
        assert!(mixed.starts_with(FILE_ATTACHMENT_ONLY_TEXT));
        assert_eq!(user_message_rail_text(&mixed), "2 attached files");
        let images = with_attachments("", &["/a/cat.png".to_string()]);
        assert!(images.starts_with(ATTACHMENT_ONLY_TEXT));
        assert!(is_attachment_only_text(ATTACHMENT_ONLY_TEXT));
        assert!(is_attachment_only_text(FILE_ATTACHMENT_ONLY_TEXT));
    }

    #[test]
    fn upload_prefixes_are_not_part_of_the_displayed_name() {
        assert_eq!(attachment_display_name("ab12cd34-notes.md"), "notes.md");
        assert_eq!(attachment_display_name("my-notes.md"), "my-notes.md");
        assert_eq!(
            attachment_display_name("zzzzzzzz-notes.md"),
            "zzzzzzzz-notes.md"
        );
        assert_eq!(attachment_display_name("notes.md"), "notes.md");
    }

    #[test]
    fn with_attachments_round_trips_through_parse() {
        let paths = vec!["/data/uploads/ab-cat.png".to_string(), "/x/dog.jpg".into()];
        let content = with_attachments("look at these", &paths);
        let parsed = parse_user_message_images(&content);
        assert_eq!(parsed.text, "look at these");
        assert_eq!(parsed.attachments.len(), 2);
        assert_eq!(parsed.attachments[0].path, "/data/uploads/ab-cat.png");
        assert_eq!(parsed.attachments[0].name, "ab-cat.png");
        assert_eq!(parsed.attachments[1].name, "dog.jpg");
        assert_eq!(parsed.attachments[0].id, "0:/data/uploads/ab-cat.png");
    }

    #[test]
    fn image_only_send_hides_placeholder_body() {
        let content = with_attachments("", &["/a/b.png".to_string()]);
        assert!(content.starts_with(ATTACHMENT_ONLY_TEXT));
        let parsed = parse_user_message_images(&content);
        assert_eq!(parsed.text, "");
        assert_eq!(parsed.attachments.len(), 1);
    }

    #[test]
    fn appshot_context_is_hidden_but_image_remains() {
        let body = format!(
            "Fix the layout\n\n{}\n<appshot app=\"Safari\">secret AX text</appshot>",
            crate::appshots::CONTEXT_MARKER
        );
        let content = with_attachments(&body, &["/a/appshot.png".to_string()]);
        let parsed = parse_user_message_images(&content);
        assert_eq!(parsed.text, "Fix the layout");
        assert_eq!(parsed.attachments.len(), 1);
        assert_eq!(parsed.attachments[0].path, "/a/appshot.png");
    }

    #[test]
    fn plain_text_passes_through_unchanged() {
        assert_eq!(with_attachments("hello", &[]), "hello");
        let parsed = parse_user_message_images("hello\n\nno images here");
        assert!(parsed.attachments.is_empty());
        assert_eq!(parsed.text, "hello\n\nno images here");
    }

    #[test]
    fn marker_is_case_insensitive_and_requires_ref_lines() {
        let parsed = parse_user_message_images(
            "hi\n\nATTACHED IMAGES (local files — open them to view):\n- /p/q.png",
        );
        assert_eq!(parsed.attachments.len(), 1);

        let empty = parse_user_message_images(
            "hi\n\nAttached images (local files — open them to view):\nnothing",
        );
        assert!(empty.attachments.is_empty());
        assert!(empty.text.contains("Attached images"));
    }

    #[test]
    fn rail_text_summarizes_image_only_sends() {
        let one = with_attachments("", &["/a/b.png".to_string()]);
        assert_eq!(user_message_rail_text(&one), "Attached image");
        let two = with_attachments("", &["/a/b.png".to_string(), "/c/d.png".into()]);
        assert_eq!(user_message_rail_text(&two), "2 attached images");
        let with_text = with_attachments("fix this", &["/a/b.png".to_string()]);
        assert_eq!(user_message_rail_text(&with_text), "fix this");
        assert_eq!(user_message_rail_text("plain"), "plain");
    }

    #[test]
    fn ensure_extension_matches_browser_heuristic() {
        assert_eq!(ensure_extension("shot.png", ImageFormat::Png), "shot.png");
        assert_eq!(ensure_extension("image", ImageFormat::Png), "image.png");
        assert_eq!(
            ensure_extension("photo.j", ImageFormat::Jpeg),
            "photo.j.jpg"
        );
        assert_eq!(
            ensure_extension("archive.tar.gz", ImageFormat::Png),
            "archive.tar.gz"
        );
    }

    #[test]
    fn supported_formats_match_engine_jail() {
        for (ext, expect) in [
            ("png", Some(ImageFormat::Png)),
            ("JPG", Some(ImageFormat::Jpeg)),
            ("webp", Some(ImageFormat::Webp)),
            ("svg", Some(ImageFormat::Svg)),
            ("ico", None),
            ("txt", None),
        ] {
            assert_eq!(
                format_by_extension(Path::new(&format!("f.{ext}"))),
                expect,
                "ext {ext}"
            );
        }
    }

    fn clipboard_bmp() -> Vec<u8> {
        let mut bmp = b"BM".to_vec();

        for field in [58u32, 0, 54, 40, 1, 1] {
            bmp.extend(field.to_le_bytes());
        }
        bmp.extend([1, 0, 32, 0]);
        bmp.extend([0; 24]);
        bmp.extend([30, 20, 10, 0]);
        bmp
    }

    #[test]
    fn pasted_bmp_screenshot_is_staged_as_an_opaque_png() {
        let staged = stage_clipboard_image(Image::from_bytes(ImageFormat::Bmp, clipboard_bmp()));
        assert_eq!(staged.image().unwrap().format, ImageFormat::Png);
        assert_eq!(staged.name, "image.png");
        let png = image::load_from_memory(staged.bytes()).unwrap();
        assert_eq!(png.into_rgba8().get_pixel(0, 0).0, [10, 20, 30, 255]);
    }

    #[test]
    fn bmp_file_is_staged_as_png_but_wallpapers_keep_the_original() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Screenshot 1.BMP");
        std::fs::write(&path, clipboard_bmp()).unwrap();

        let staged = stage_file(&path).unwrap();
        assert_eq!(staged.image().unwrap().format, ImageFormat::Png);
        assert_eq!(staged.name, "Screenshot 1.png");
        assert!(image::load_from_memory(staged.bytes()).is_ok());

        let verbatim = stage_file_verbatim(&path).unwrap();
        assert_eq!(verbatim.image().unwrap().format, ImageFormat::Bmp);
        assert_eq!(verbatim.name, "Screenshot 1.BMP");
        assert_eq!(verbatim.bytes(), clipboard_bmp());
    }

    #[test]
    fn non_bmp_files_are_staged_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shot.png");
        image::RgbImage::new(1, 1).save(&path).unwrap();
        let staged = stage_file(&path).unwrap();
        assert_eq!(staged.name, "shot.png");
        assert_eq!(staged.bytes(), std::fs::read(&path).unwrap());
    }

    #[test]
    fn undecodable_bmp_is_refused_for_files_and_kept_for_pastes() {
        let broken = b"BM not really a bitmap".to_vec();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("broken.bmp");
        std::fs::write(&path, &broken).unwrap();
        assert_eq!(
            stage_file(&path).err().unwrap(),
            "broken.bmp is not a valid image."
        );

        let pasted = stage_clipboard_image(Image::from_bytes(ImageFormat::Bmp, broken));
        assert_eq!(pasted.image().unwrap().format, ImageFormat::Bmp);
        assert_eq!(pasted.name, "image.bmp");
    }

    #[test]
    fn retry_ladder_is_2s_doubling_capped_at_15s() {
        assert_eq!(retry_delay(0), Duration::from_millis(2_000));
        assert_eq!(retry_delay(1), Duration::from_millis(4_000));
        assert_eq!(retry_delay(2), Duration::from_millis(8_000));
        assert_eq!(retry_delay(3), Duration::from_millis(15_000));
        assert_eq!(retry_delay(9), Duration::from_millis(15_000));
    }

    #[test]
    fn upload_chunk_fits_the_transport_frame_ceiling() {
        assert!(UPLOAD_CHUNK_B64_CHARS + 1_024 < 1_048_576);

        assert_eq!(UPLOAD_CHUNK_B64_CHARS % 4, 0);
    }

    #[test]
    fn chunk_ranges_cover_the_buffer_exactly() {
        assert_eq!(chunk_ranges(0), vec![(0, 0..0)]);

        let exact = chunk_ranges(UPLOAD_CHUNK_B64_CHARS * 2);
        assert_eq!(exact.len(), 2);
        assert_eq!(
            exact[1],
            (1, UPLOAD_CHUNK_B64_CHARS..UPLOAD_CHUNK_B64_CHARS * 2)
        );

        let partial = chunk_ranges(UPLOAD_CHUNK_B64_CHARS + 7);
        assert_eq!(partial.len(), 2);
        assert_eq!(
            partial[1],
            (1, UPLOAD_CHUNK_B64_CHARS..UPLOAD_CHUNK_B64_CHARS + 7)
        );

        let mut expected_start = 0;
        for (seq, range) in &partial {
            assert_eq!(range.start, expected_start, "seq {seq} contiguous");
            expected_start = range.end;
        }
        assert_eq!(expected_start, UPLOAD_CHUNK_B64_CHARS + 7);
    }

    #[test]
    fn attachment_deadline_scales_and_caps() {
        assert_eq!(attachment_deadline(1), Duration::from_secs(135));

        assert_eq!(attachment_deadline(1_000), Duration::from_secs(900));
    }
}

#[cfg(test)]
mod generated_image_tests {
    use super::*;

    #[test]
    fn generated_image_cache_isolates_policy_aliases_and_load_claims() {
        let owner = "policy-audit-owner";
        let path = "/uploads/policy01-image.png";
        let png = AttachmentKey::new(owner, path, Some("image/png"));
        let gif = AttachmentKey::new(owner, path, Some("image/gif"));
        let raw = Arc::new(Image::from_bytes(ImageFormat::Gif, b"GIF89a".to_vec()));
        seed_attachment(owner, path, "image.gif", raw.clone());
        seed_attachment_alias(owner, "policy01", "image.gif", raw.clone());
        assert!(matches!(
            attachment_snapshot_for(&png),
            AttachmentSnapshot::Loading
        ));
        let alias = AttachmentKey::new(owner, "/another/policy01-image.png", Some("image/png"));
        assert!(matches!(
            attachment_snapshot_for(&alias),
            AttachmentSnapshot::Loading
        ));
        assert!(begin_load_for(&png));
        assert!(!begin_load_for(&png));
        assert!(begin_load_for(&gif));
        drop(AttachmentLoadGuard(png.clone()));
        assert!(matches!(
            attachment_snapshot_for(&png),
            AttachmentSnapshot::Error { .. }
        ));
        assert!(matches!(
            attachment_snapshot_for(&gif),
            AttachmentSnapshot::Loading
        ));
        store_loaded_for(&gif, "image.gif".into(), raw);
        assert!(matches!(
            attachment_snapshot_for(&png),
            AttachmentSnapshot::Error { .. }
        ));
        assert!(matches!(
            attachment_snapshot_for(&gif),
            AttachmentSnapshot::Loaded(_)
        ));
        let changed = AttachmentKey::new(owner, path, Some("image/jpeg"));
        assert!(matches!(
            attachment_snapshot_for(&changed),
            AttachmentSnapshot::Loading
        ));
    }

    #[test]
    fn generated_image_history_is_evicted_with_decoded_memory_accounting() {
        let mut cache = ImageCache::default();

        for i in 0..100 {
            let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
            bytes.extend_from_slice(&2048_u32.to_be_bytes());
            bytes.extend_from_slice(&2048_u32.to_be_bytes());
            cache.insert_loaded(
                AttachmentKey::new("bounded-history", &format!("/{i}.png"), Some("image/png")),
                CachedAttachmentImage {
                    name: "generated.png".into(),
                    image: Arc::new(Image::from_bytes(ImageFormat::Png, bytes)),
                },
            );
            assert!(cache.loaded_bytes <= IMAGE_CACHE_BUDGET_BYTES);

            cache.pending_free.clear();
        }
        assert!(!cache.map.contains_key(&AttachmentKey::new(
            "bounded-history",
            "/0.png",
            Some("image/png")
        )));
        assert!(cache.map.contains_key(&AttachmentKey::new(
            "bounded-history",
            "/99.png",
            Some("image/png")
        )));
    }

    #[test]
    fn generated_image_decoder_checks_actual_type_and_downsamples() {
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgba8(3072, 16)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let bytes = png.into_inner();
        assert!(
            crate::image_media::decode_generated_image(
                bytes.clone(),
                "image/jpeg",
                MAX_ATTACHMENT_BYTES as usize
            )
            .is_err()
        );
        let decoded = crate::image_media::decode_generated_image(
            bytes,
            "image/png",
            MAX_ATTACHMENT_BYTES as usize,
        )
        .unwrap();
        assert_eq!(decoded.width, 2048.0);
        assert!(decoded.bytes < IMAGE_CACHE_BUDGET_BYTES);
        assert!(
            crate::image_media::decode_generated_image(
                b"GIF89a".to_vec(),
                "image/gif",
                MAX_ATTACHMENT_BYTES as usize
            )
            .is_err()
        );
    }

    #[test]
    fn generated_image_animation_retains_only_first_static_frame() {
        let mut bytes = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut bytes);
            for color in [[255, 0, 0, 255], [0, 0, 255, 255]] {
                encoder
                    .encode_frame(image::Frame::new(image::RgbaImage::from_pixel(
                        16,
                        16,
                        image::Rgba(color),
                    )))
                    .unwrap();
            }
        }
        let decoded = crate::image_media::decode_generated_image(
            bytes,
            "image/gif",
            MAX_ATTACHMENT_BYTES as usize,
        )
        .unwrap();
        assert_eq!(
            image::guess_format(&decoded.image.bytes).unwrap(),
            image::ImageFormat::Png
        );
        let pixels = image::load_from_memory(&decoded.image.bytes)
            .unwrap()
            .to_rgba8();
        assert_eq!(pixels.get_pixel(0, 0).0, [255, 0, 0, 255]);
    }

    struct ImageRpc {
        calls: Arc<Mutex<Vec<serde_json::Value>>>,
        bytes: Vec<u8>,
    }

    #[async_trait::async_trait]
    impl space_rpc::RpcService for ImageRpc {
        async fn handle(
            &self,
            method: &str,
            params: serde_json::Value,
        ) -> Result<space_rpc::RpcReply, space_rpc::RpcError> {
            assert_eq!(method, methods::READ_ATTACHMENT_CHUNK);
            self.calls.lock().unwrap().push(params);
            space_rpc::RpcReply::value(
                &serde_json::json!({"name":"generated.png", "mimeType":"image/png", "data":BASE64.encode(&self.bytes), "nextOffset": self.bytes.len(), "done":true}),
            )
        }
    }

    struct FileRpc(Vec<u8>);

    #[async_trait::async_trait]
    impl space_rpc::RpcService for FileRpc {
        async fn handle(
            &self,
            _: &str,
            _: serde_json::Value,
        ) -> Result<space_rpc::RpcReply, space_rpc::RpcError> {
            space_rpc::RpcReply::value(&serde_json::json!({
                "name": "ab12cd34-notes.md",
                "mimeType": "application/octet-stream",
                "data": BASE64.encode(&self.0),
                "nextOffset": self.0.len(),
                "done": true,
            }))
        }
    }

    #[test]
    fn chips_stand_in_for_their_attachments() {
        use space_proto::attachment_mentions::attachment_mention_link;
        let paths: Vec<String> = [
            "/uploads/ab12cd34-Image_1.png",
            "pending://att-2/my notes.md",
            "/uploads/ef56ab78-Image_3.png",
            "/uploads/0a1b2c3d-Cargo.toml",
        ]
        .map(String::from)
        .to_vec();
        let text = format!(
            "compare {} with {}",
            attachment_mention_link(1, None),
            attachment_mention_link(2, Some("my notes.md")),
        );

        assert_eq!(unchipped_attachments(&text, &paths), [&paths[2], &paths[3]]);

        let committed = vec!["/uploads/12345678-my_notes.md".to_string()];
        assert!(unchipped_attachments(&text, &committed).is_empty());

        assert_eq!(unchipped_attachments("Image 1", &paths).len(), 4);
    }

    #[tokio::test]
    async fn a_queued_file_reads_back_with_its_bytes_and_display_name() {
        let executor = gpui_platform::background_executor();
        for bytes in [b"# notes\n".to_vec(), Vec::new()] {
            let engine = EngineHandle::from_test_client(space_rpc::memory_client(Arc::new(
                FileRpc(bytes.clone()),
            )));
            let file = read_attachment_file(&engine, &executor, "/uploads/ab12cd34-notes.md")
                .await
                .unwrap();
            assert_eq!(file.name, "notes.md");
            assert_eq!(file.bytes(), bytes);
            assert!(file.image().is_none());

            if bytes.is_empty() {
                let image =
                    read_attachment_image(&engine, &executor, "/uploads/ab12cd34-notes.md", None)
                        .await;
                assert!(image.is_none());
            }
        }
    }

    #[test]
    fn generated_image_cancelled_load_releases_claim_without_losing_completed_images() {
        let owner = "cancelled-generated-owner";
        let path = "/fixture/cancelled-generated.png";
        assert!(begin_load(owner, path));
        drop(AttachmentLoadGuard(key(owner, path)));
        assert!(matches!(
            attachment_snapshot(owner, path),
            AttachmentSnapshot::Error { .. }
        ));
        let image = Arc::new(Image::from_bytes(ImageFormat::Png, Vec::new()));
        store_loaded(owner, path, "generated.png".into(), image);
        drop(AttachmentLoadGuard(key(owner, path)));
        assert!(matches!(
            attachment_snapshot(owner, path),
            AttachmentSnapshot::Loaded(_)
        ));
    }

    #[test]
    fn generated_image_decode_accepts_attachment_byte_cap_but_rejects_excess() {
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgba8(1, 1)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let mut bytes = png.into_inner();

        bytes.resize(9 * 1024 * 1024, 0);
        assert!(
            crate::image_media::decode_raster_image(bytes.clone(), MAX_ATTACHMENT_BYTES as usize)
                .is_ok()
        );
        assert!(crate::image_media::decode_raster_image(bytes, 8 * 1024 * 1024).is_err());
    }
}
