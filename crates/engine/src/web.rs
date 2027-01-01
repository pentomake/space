const INDEX_HTML: &[u8] = include_bytes!("web/index.html");
const APP_JS: &[u8] = include_bytes!("web/app.js");
const RPC_JS: &[u8] = include_bytes!("web/rpc.js");
const TRANSCRIPT_JS: &[u8] = include_bytes!("web/transcript.js");
const UTIL_JS: &[u8] = include_bytes!("web/util.js");
const THEME_JS: &[u8] = include_bytes!("web/theme.js");
const STYLE_CSS: &[u8] = include_bytes!("web/style.css");
const FONT_GEIST: &[u8] = include_bytes!("web/fonts/Geist.ttf");
const FONT_GEIST_MEDIUM: &[u8] = include_bytes!("web/fonts/Geist-Medium.ttf");
const FONT_GEIST_SEMIBOLD: &[u8] = include_bytes!("web/fonts/Geist-SemiBold.ttf");
const FONT_GEIST_MONO: &[u8] = include_bytes!("web/fonts/GeistMono.ttf");
const FONT_GEIST_MONO_MEDIUM: &[u8] = include_bytes!("web/fonts/GeistMono-Medium.ttf");
const ICON_SVG: &[u8] = include_bytes!("web/icon.svg");
const ICON_ANTIGRAVITY: &[u8] = include_bytes!("web/icons/antigravity-mark.svg");
const ICON_CLAUDE: &[u8] = include_bytes!("web/icons/claude-mark.svg");
const ICON_CURSOR: &[u8] = include_bytes!("web/icons/cursor-mark.svg");
const ICON_DEVIN: &[u8] = include_bytes!("web/icons/devin-mark.svg");
const ICON_FX: &[u8] = include_bytes!("web/icons/fx-mark.svg");
const ICON_GROK: &[u8] = include_bytes!("web/icons/grok-mark.svg");
const ICON_HERMES: &[u8] = include_bytes!("web/icons/hermes-mark.svg");
const ICON_MUSE: &[u8] = include_bytes!("web/icons/muse-mark.svg");
const ICON_OPENAI: &[u8] = include_bytes!("web/icons/openai-mark.svg");
const ICON_OPENCODE: &[u8] = include_bytes!("web/icons/opencode-mark.svg");
const ICON_PI: &[u8] = include_bytes!("web/icons/pi-mark.svg");
const ICON_TERMINAL: &[u8] = include_bytes!("web/icons/terminal.svg");
const ICON_GIT_BRANCH: &[u8] = include_bytes!("web/icons/git-branch.svg");
const ICON_CHECK: &[u8] = include_bytes!("web/icons/check.svg");
const ICON_CHAT_ROUND: &[u8] = include_bytes!("web/icons/chat-round-line.svg");
const ICON_ARROW_DOWN: &[u8] = include_bytes!("web/icons/arrow-down.svg");
const ICON_DOCUMENT: &[u8] = include_bytes!("web/icons/document.svg");
const ICON_DOCUMENT_ADD: &[u8] = include_bytes!("web/icons/document-add.svg");
const ICON_MAGNIFER: &[u8] = include_bytes!("web/icons/magnifer.svg");
const ICON_PEN: &[u8] = include_bytes!("web/icons/pen.svg");
const ICON_FOLDER_WITH_FILES: &[u8] = include_bytes!("web/icons/folder-with-files.svg");
const ICON_GLOBAL: &[u8] = include_bytes!("web/icons/global.svg");
const ICON_CHECKLIST: &[u8] = include_bytes!("web/icons/checklist.svg");
const ICON_WIDGET: &[u8] = include_bytes!("web/icons/widget.svg");
const ICON_BOT: &[u8] = include_bytes!("web/icons/bot.svg");
const ICON_ALT_ARROW_RIGHT: &[u8] = include_bytes!("web/icons/alt-arrow-right.svg");
const ICON_ALT_ARROW_DOWN: &[u8] = include_bytes!("web/icons/alt-arrow-down.svg");
const ICON_FILE_DOCUMENT: &[u8] = include_bytes!("web/icons/file-document.svg");
const ICON_ARROW_LEFT: &[u8] = include_bytes!("web/icons/arrow-left.svg");
const ICON_ARROW_RIGHT: &[u8] = include_bytes!("web/icons/arrow-right.svg");
const ICON_PLUS: &[u8] = include_bytes!("web/icons/plus.svg");
const ICON_MORE_HORIZONTAL: &[u8] = include_bytes!("web/icons/more-horizontal.svg");
const ICON_FOLDER: &[u8] = include_bytes!("web/icons/folder.svg");
const ICON_SIDEBAR: &[u8] = include_bytes!("web/icons/sidebar.svg");
const ICON_SIDEBAR_CLOSED: &[u8] = include_bytes!("web/icons/sidebar-closed.svg");

pub(crate) const CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self'; \
    img-src 'self' blob: data:; connect-src 'self' ws: wss:; media-src 'self'; \
    font-src 'self'; worker-src 'self'; base-uri 'none'; \
    form-action 'self'; frame-ancestors 'none'";

struct Asset {
    path: &'static str,
    mime: &'static str,
    bytes: &'static [u8],
}

const ASSETS: &[Asset] = &[
    Asset {
        path: "/index.html",
        mime: "text/html; charset=utf-8",
        bytes: INDEX_HTML,
    },
    Asset {
        path: "/app.js",
        mime: "text/javascript; charset=utf-8",
        bytes: APP_JS,
    },
    Asset {
        path: "/rpc.js",
        mime: "text/javascript; charset=utf-8",
        bytes: RPC_JS,
    },
    Asset {
        path: "/transcript.js",
        mime: "text/javascript; charset=utf-8",
        bytes: TRANSCRIPT_JS,
    },
    Asset {
        path: "/util.js",
        mime: "text/javascript; charset=utf-8",
        bytes: UTIL_JS,
    },
    Asset {
        path: "/theme.js",
        mime: "text/javascript; charset=utf-8",
        bytes: THEME_JS,
    },
    Asset {
        path: "/style.css",
        mime: "text/css; charset=utf-8",
        bytes: STYLE_CSS,
    },
    Asset {
        path: "/fonts/Geist.ttf",
        mime: "font/ttf",
        bytes: FONT_GEIST,
    },
    Asset {
        path: "/fonts/Geist-Medium.ttf",
        mime: "font/ttf",
        bytes: FONT_GEIST_MEDIUM,
    },
    Asset {
        path: "/fonts/Geist-SemiBold.ttf",
        mime: "font/ttf",
        bytes: FONT_GEIST_SEMIBOLD,
    },
    Asset {
        path: "/fonts/GeistMono.ttf",
        mime: "font/ttf",
        bytes: FONT_GEIST_MONO,
    },
    Asset {
        path: "/fonts/GeistMono-Medium.ttf",
        mime: "font/ttf",
        bytes: FONT_GEIST_MONO_MEDIUM,
    },
    Asset {
        path: "/icon.svg",
        mime: "image/svg+xml",
        bytes: ICON_SVG,
    },
    Asset {
        path: "/icons/antigravity-mark.svg",
        mime: "image/svg+xml",
        bytes: ICON_ANTIGRAVITY,
    },
    Asset {
        path: "/icons/claude-mark.svg",
        mime: "image/svg+xml",
        bytes: ICON_CLAUDE,
    },
    Asset {
        path: "/icons/cursor-mark.svg",
        mime: "image/svg+xml",
        bytes: ICON_CURSOR,
    },
    Asset {
        path: "/icons/devin-mark.svg",
        mime: "image/svg+xml",
        bytes: ICON_DEVIN,
    },
    Asset {
        path: "/icons/fx-mark.svg",
        mime: "image/svg+xml",
        bytes: ICON_FX,
    },
    Asset {
        path: "/icons/grok-mark.svg",
        mime: "image/svg+xml",
        bytes: ICON_GROK,
    },
    Asset {
        path: "/icons/hermes-mark.svg",
        mime: "image/svg+xml",
        bytes: ICON_HERMES,
    },
    Asset {
        path: "/icons/muse-mark.svg",
        mime: "image/svg+xml",
        bytes: ICON_MUSE,
    },
    Asset {
        path: "/icons/openai-mark.svg",
        mime: "image/svg+xml",
        bytes: ICON_OPENAI,
    },
    Asset {
        path: "/icons/opencode-mark.svg",
        mime: "image/svg+xml",
        bytes: ICON_OPENCODE,
    },
    Asset {
        path: "/icons/pi-mark.svg",
        mime: "image/svg+xml",
        bytes: ICON_PI,
    },
    Asset {
        path: "/icons/terminal.svg",
        mime: "image/svg+xml",
        bytes: ICON_TERMINAL,
    },
    Asset {
        path: "/icons/git-branch.svg",
        mime: "image/svg+xml",
        bytes: ICON_GIT_BRANCH,
    },
    Asset {
        path: "/icons/check.svg",
        mime: "image/svg+xml",
        bytes: ICON_CHECK,
    },
    Asset {
        path: "/icons/chat-round-line.svg",
        mime: "image/svg+xml",
        bytes: ICON_CHAT_ROUND,
    },
    Asset {
        path: "/icons/arrow-down.svg",
        mime: "image/svg+xml",
        bytes: ICON_ARROW_DOWN,
    },
    Asset {
        path: "/icons/document.svg",
        mime: "image/svg+xml",
        bytes: ICON_DOCUMENT,
    },
    Asset {
        path: "/icons/document-add.svg",
        mime: "image/svg+xml",
        bytes: ICON_DOCUMENT_ADD,
    },
    Asset {
        path: "/icons/magnifer.svg",
        mime: "image/svg+xml",
        bytes: ICON_MAGNIFER,
    },
    Asset {
        path: "/icons/pen.svg",
        mime: "image/svg+xml",
        bytes: ICON_PEN,
    },
    Asset {
        path: "/icons/folder-with-files.svg",
        mime: "image/svg+xml",
        bytes: ICON_FOLDER_WITH_FILES,
    },
    Asset {
        path: "/icons/global.svg",
        mime: "image/svg+xml",
        bytes: ICON_GLOBAL,
    },
    Asset {
        path: "/icons/checklist.svg",
        mime: "image/svg+xml",
        bytes: ICON_CHECKLIST,
    },
    Asset {
        path: "/icons/widget.svg",
        mime: "image/svg+xml",
        bytes: ICON_WIDGET,
    },
    Asset {
        path: "/icons/bot.svg",
        mime: "image/svg+xml",
        bytes: ICON_BOT,
    },
    Asset {
        path: "/icons/alt-arrow-right.svg",
        mime: "image/svg+xml",
        bytes: ICON_ALT_ARROW_RIGHT,
    },
    Asset {
        path: "/icons/alt-arrow-down.svg",
        mime: "image/svg+xml",
        bytes: ICON_ALT_ARROW_DOWN,
    },
    Asset {
        path: "/icons/file-document.svg",
        mime: "image/svg+xml",
        bytes: ICON_FILE_DOCUMENT,
    },
    Asset {
        path: "/icons/arrow-left.svg",
        mime: "image/svg+xml",
        bytes: ICON_ARROW_LEFT,
    },
    Asset {
        path: "/icons/arrow-right.svg",
        mime: "image/svg+xml",
        bytes: ICON_ARROW_RIGHT,
    },
    Asset {
        path: "/icons/plus.svg",
        mime: "image/svg+xml",
        bytes: ICON_PLUS,
    },
    Asset {
        path: "/icons/more-horizontal.svg",
        mime: "image/svg+xml",
        bytes: ICON_MORE_HORIZONTAL,
    },
    Asset {
        path: "/icons/folder.svg",
        mime: "image/svg+xml",
        bytes: ICON_FOLDER,
    },
    Asset {
        path: "/icons/sidebar.svg",
        mime: "image/svg+xml",
        bytes: ICON_SIDEBAR,
    },
    Asset {
        path: "/icons/sidebar-closed.svg",
        mime: "image/svg+xml",
        bytes: ICON_SIDEBAR_CLOSED,
    },
];

const WEB_DIR_ENV: &str = "SPACE_WEB_DIR";

fn mime_for(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("") {
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "html" => "text/html; charset=utf-8",
        "json" => "application/json",
        "ttf" => "font/ttf",
        "wav" => "audio/wav",
        "mp3" => "audio/mpeg",
        "ogg" => "audio/ogg",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    }
}

const DEV_WEB_EXTENSIONS: &[&str] = &[
    "js",
    "mjs",
    "css",
    "html",
    "json",
    "png",
    "jpg",
    "jpeg",
    "webp",
    "gif",
    "svg",
    "ico",
    "wav",
    "mp3",
    "ogg",
    "woff2",
];

fn dev_web_dir() -> Option<std::path::PathBuf> {
    std::env::var_os(WEB_DIR_ENV).map(std::path::PathBuf::from)
}

fn dev_web_relative(path: &str) -> Option<std::path::PathBuf> {
    let rel = path.strip_prefix('/')?;
    if rel.is_empty() {
        return None;
    }
    for segment in rel.split('/') {
        if segment.is_empty()
            || segment.starts_with('.')
            || !segment
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        {
            return None;
        }
    }
    let file_name = rel.rsplit('/').next()?;
    let (_, ext) = file_name.rsplit_once('.')?;
    let ext = ext.to_ascii_lowercase();
    if !DEV_WEB_EXTENSIONS.contains(&ext.as_str()) {
        return None;
    }
    let mut out = std::path::PathBuf::new();
    for segment in rel.split('/') {
        out.push(segment);
    }
    Some(out)
}

pub(crate) fn is_asset_path(path: &str) -> bool {
    ASSETS.iter().any(|a| a.path == path)
        || (dev_web_dir().is_some() && dev_web_relative(path).is_some())
}

fn embedded_asset(path: &str) -> Option<(Vec<u8>, &'static str)> {
    ASSETS
        .iter()
        .find(|a| a.path == path)
        .map(|a| (a.bytes.to_vec(), a.mime))
}

pub(crate) async fn asset_bytes(path: &str) -> Option<(Vec<u8>, &'static str)> {
    if let Some(dir) = dev_web_dir()
        && let Some(rel) = dev_web_relative(path)
    {
        let file = dir.join(rel);
        match tokio::fs::read(&file).await {
            Ok(bytes) => return Some((bytes, mime_for(path))),
            Err(err) => {
                if ASSETS.iter().any(|a| a.path == path) {
                    tracing::debug!(path, file = %file.display(), error = %err,
                        "web: asset missing on disk; serving the embedded copy");
                }
            }
        }
    }
    embedded_asset(path)
}

const COMPUTER_TOKEN: &str = "__SPACE_COMPUTER_NAME__";
const PAIRED_ATTR_TOKEN: &str = "__PAIRED_ATTR__";
const BOOTSTRAP_TOKEN: &str = "__SPACE_BOOTSTRAP__";
const ACCESS_TOKEN: &str = "__SPACE_ACCESS_LABEL__";
const MODEL_CHIP_TOKEN: &str = "__SPACE_MODEL_CHIP__";

fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

fn reasoning_label(level: &str) -> &str {
    match level {
        "minimal" => "Minimal",
        "low" => "Low",
        "medium" => "Medium",
        "high" => "High",
        "xhigh" => "X-High",
        "max" => "Max",
        "ultra" => "Ultra",
        "persistent" => "Persistent",
        "ultracode" => "Ultracode",
        "ultrathink" => "Ultrathink",
        other => other,
    }
}

fn access_label(access: Option<&str>) -> &'static str {
    match access {
        Some("supervised") => "Supervised",
        Some("auto-accept-edits") => "Auto-accept edits",
        Some("full-access") => "Full access",
        _ => "",
    }
}

fn initial_model_chip(harness_id: Option<&str>, model_label: Option<&str>, suffix: &str) -> String {
    let hidden = if model_label.is_some() { "" } else { " hidden" };
    let harness_attr = match harness_id {
        Some(id) => format!(" data-harness=\"{}\"", escape_html(id)),
        None => String::new(),
    };
    let icon_hidden = if harness_id.is_some() { "" } else { " hidden" };
    let suffix_hidden = if suffix.is_empty() { " hidden" } else { "" };
    let label = escape_html(model_label.unwrap_or(""));
    let suffix_text = escape_html(suffix);
    format!(
        "<button id=\"model-chip\" type=\"button\" class=\"model-chip\"{hidden} aria-haspopup=\"menu\" aria-expanded=\"false\" aria-label=\"Agent and model\" disabled><span id=\"model-chip-icon\" class=\"model-chip-icon\"{harness_attr}{icon_hidden} aria-hidden=\"true\"></span><span id=\"model-chip-label\" class=\"model-chip-label\">{label}</span><span id=\"model-chip-suffix\" class=\"model-chip-suffix\"{suffix_hidden}>{suffix_text}</span></button>"
    )
}

fn initial_picker(bootstrap: &str) -> (String, String) {
    let value: serde_json::Value = match serde_json::from_str(bootstrap) {
        Ok(value) => value,
        Err(_) => return (String::new(), initial_model_chip(None, None, "")),
    };
    let config = value.get("config");
    let harness_id = config.and_then(|c| c.get("harness")).and_then(|v| v.as_str());
    let model_id = config.and_then(|c| c.get("model")).and_then(|v| v.as_str());
    let configured_reasoning = config
        .and_then(|c| c.get("reasoning"))
        .and_then(|v| v.as_str());
    let access = config.and_then(|c| c.get("access")).and_then(|v| v.as_str());
    let access_text = access_label(access).to_string();
    let Some(harness_id) = harness_id else {
        return (access_text, initial_model_chip(None, None, ""));
    };

    let descriptor = value
        .get("harnesses")
        .and_then(|v| v.as_array())
        .and_then(|harnesses| {
            harnesses
                .iter()
                .find(|h| h.get("id").and_then(|v| v.as_str()) == Some(harness_id))
        });
    let models = value.get("models").and_then(|v| v.as_array());
    let model = model_id.and_then(|id| {
        models.and_then(|list| {
            list.iter()
                .find(|m| m.get("id").and_then(|v| v.as_str()) == Some(id))
        })
    });
    let model_label = model.and_then(|m| {
        let label = m.get("label").and_then(|v| v.as_str()).unwrap_or("");
        if !label.is_empty() {
            Some(label.to_string())
        } else {
            m.get("id")
                .and_then(|v| v.as_str())
                .filter(|id| !id.is_empty())
                .map(str::to_string)
        }
    });
    let Some(model_label) = model_label else {
        return (access_text, initial_model_chip(Some(harness_id), None, ""));
    };

    let model_ladder = model
        .and_then(|m| m.get("reasoningLevels"))
        .and_then(|v| v.as_array());
    let descriptor_ladder = descriptor
        .and_then(|d| d.get("reasoningLevels"))
        .and_then(|v| v.as_array());
    let ladder = match model_ladder.filter(|levels| !levels.is_empty()) {
        Some(levels) => Some(levels),
        None => descriptor_ladder.filter(|levels| !levels.is_empty()),
    };
    let suffix = match ladder.filter(|levels| levels.len() > 1) {
        Some(levels) => {
            let reasoning = match configured_reasoning {
                Some(level) if levels.iter().any(|v| v.as_str() == Some(level)) => Some(level),
                _ => {
                    if levels.iter().any(|v| v.as_str() == Some("high")) {
                        Some("high")
                    } else if levels.iter().any(|v| v.as_str() == Some("medium")) {
                        Some("medium")
                    } else {
                        levels.first().and_then(|v| v.as_str())
                    }
                }
            };
            reasoning.map(reasoning_label).unwrap_or("").to_string()
        }
        None => String::new(),
    };
    (
        access_text,
        initial_model_chip(Some(harness_id), Some(&model_label), &suffix),
    )
}

fn render_page(shell: &str, computer_name: &str, paired: bool, bootstrap: &str) -> String {
    let (access_text, model_chip) = initial_picker(bootstrap);
    shell
        .replace(COMPUTER_TOKEN, &escape_html(computer_name))
        .replace(
            PAIRED_ATTR_TOKEN,
            if paired { r#"data-paired="1""# } else { "" },
        )
        .replace(ACCESS_TOKEN, &access_text)
        .replace(MODEL_CHIP_TOKEN, &model_chip)
        .replace(BOOTSTRAP_TOKEN, bootstrap)
}

pub(crate) async fn page_html(computer_name: &str, paired: bool, bootstrap: &str) -> String {
    let shell = match asset_bytes("/index.html").await {
        Some((bytes, _)) => String::from_utf8_lossy(&bytes).into_owned(),
        None => String::from_utf8_lossy(INDEX_HTML).into_owned(),
    };
    render_page(&shell, computer_name, paired, bootstrap)
}

pub(crate) fn accent_stylesheet(accent: Option<&str>, ui_font_size: f64) -> String {
    let scale = ui_font_size.clamp(12.0, 20.0) / 16.0;
    let accent_css = match accent {
        Some(hex) => format!(":root {{ --accent: {hex}; }}\n"),
        None => "/* Space's default accent */\n".to_string(),
    };
    format!(":root {{ --ui-rem-scale: {scale}; }}\n{accent_css}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_assets_cover_the_client_shell() {
        for path in [
            "/index.html",
            "/app.js",
            "/rpc.js",
            "/transcript.js",
            "/util.js",
            "/theme.js",
            "/style.css",
            "/fonts/Geist.ttf",
            "/fonts/Geist-Medium.ttf",
            "/fonts/Geist-SemiBold.ttf",
            "/fonts/GeistMono.ttf",
            "/fonts/GeistMono-Medium.ttf",
            "/icon.svg",
            "/icons/antigravity-mark.svg",
            "/icons/claude-mark.svg",
            "/icons/cursor-mark.svg",
            "/icons/devin-mark.svg",
            "/icons/fx-mark.svg",
            "/icons/grok-mark.svg",
            "/icons/hermes-mark.svg",
            "/icons/muse-mark.svg",
            "/icons/openai-mark.svg",
            "/icons/opencode-mark.svg",
            "/icons/pi-mark.svg",
            "/icons/terminal.svg",
            "/icons/git-branch.svg",
            "/icons/check.svg",
            "/icons/chat-round-line.svg",
            "/icons/arrow-down.svg",
            "/icons/document.svg",
            "/icons/document-add.svg",
            "/icons/magnifer.svg",
            "/icons/pen.svg",
            "/icons/folder-with-files.svg",
            "/icons/global.svg",
            "/icons/checklist.svg",
            "/icons/widget.svg",
            "/icons/bot.svg",
            "/icons/alt-arrow-right.svg",
            "/icons/alt-arrow-down.svg",
            "/icons/file-document.svg",
            "/icons/arrow-left.svg",
            "/icons/arrow-right.svg",
            "/icons/plus.svg",
            "/icons/more-horizontal.svg",
            "/icons/folder.svg",
            "/icons/sidebar.svg",
            "/icons/sidebar-closed.svg",
        ] {
            let (bytes, mime) = embedded_asset(path).unwrap_or_else(|| panic!("{path} missing"));
            assert!(!bytes.is_empty(), "{path} is empty");
            assert!(mime.contains('/'), "{path} has a content type");
        }
        assert!(embedded_asset("/not-a-file").is_none());
    }

    #[test]
    fn the_served_page_carries_the_computer_name_safely() {
        let shell = String::from_utf8_lossy(INDEX_HTML);
        assert_eq!(shell.matches(COMPUTER_TOKEN).count(), 1);
        let page = render_page(&shell, "Space Desktop", false, "null");
        assert!(page.contains("Space Desktop"));
        assert!(!page.contains(COMPUTER_TOKEN));
        assert!(!page.contains(PAIRED_ATTR_TOKEN));
        assert!(!page.contains(ACCESS_TOKEN));
        assert!(!page.contains(MODEL_CHIP_TOKEN));

        let paired = render_page(&shell, "Space Desktop", true, "null");
        assert!(paired.contains(r#"data-paired="1""#));

        let bootstrap = r#"{"config":{"harness":"codex","model":"gpt-5","reasoning":"high","access":"supervised"},"harnesses":[{"id":"codex","reasoningLevels":["low","high"]}],"models":[{"id":"gpt-5","label":"GPT-5 & <Pro>","reasoningLevels":["low","high"]}]}"#;
        let ready = render_page(&shell, "Space Desktop", true, bootstrap);
        assert!(ready.contains(">Supervised<"));
        assert!(ready.contains("data-harness=\"codex\""));
        assert!(ready.contains(">GPT-5 &amp; &lt;Pro&gt;<"));
        assert!(ready.contains(">High<"));
        assert!(!ready.contains(MODEL_CHIP_TOKEN));

        let hostile = render_page(&shell, "<img src=x onerror=alert(1)>", false, "null");
        assert!(!hostile.contains("<img src=x"));
        assert!(hostile.contains("&lt;img src=x onerror=alert(1)&gt;"));
        assert_eq!(escape_html("a&b'c\"d"), "a&amp;b&#39;c&quot;d");
    }

    #[test]
    fn dev_web_paths_stay_inside_the_folder_and_allow_only_assets() {
        assert!(dev_web_relative("/app.js").is_some());
        assert!(dev_web_relative("/src/chat/view.js").is_some());
        assert!(dev_web_relative("/style.css").is_some());
        for hostile in [
            "/../secret.js",
            "/a/../../secret.js",
            "/a\\b.js",
            "/.hidden.js",
            "/C:/Windows/win.ini",
            "/%2e%2e/secret.js",
            "/secret.env",
            "/config.json.bak",
            "//app.js",
            "/app.js/",
            "/",
        ] {
            assert!(
                dev_web_relative(hostile).is_none(),
                "{hostile} must be refused"
            );
        }
    }

    #[test]
    fn accent_stylesheet_carries_the_validated_color() {
        assert!(
            accent_stylesheet(Some("#ff8800"), 16.0).contains("--accent: #ff8800;"),
            "accent is emitted"
        );
        let none = accent_stylesheet(None, 18.0);
        assert!(!none.contains("--accent:"));
        assert!(none.contains("--ui-rem-scale: 1.125;"));
    }
}
