//! Linux host operations for the shared Agent panel: attachment files, their
//! previews, thread deletion and full-access consent. The reducer and consent
//! state machine stay in `pm-builtins`/`pm-panel-agentpanel`; this module only
//! presents the same platform requests.

use super::Editor;
use crate::platform::{OpenOutcome, PickKind, PlatformIo};
use crate::seams::alert::{Alert, AlertHost, Button};
use crate::seams::window::WindowRef;
use gpui::{AppContext, Context, Render, Window, div, img, prelude::*, px, rgb, size};
use pm_builtins::Builtins;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

/// The Agent panel's attachment records for chosen files, matching main's
/// model exactly: images as data URLs, UTF-8 text as content, other bytes as
/// base64; at most six files, each at most 20 MB. Linux uses the same
/// offscreen thumbnail cache already shared by the shell; video thumbnails are
/// made only when the Linux ffmpeg binary is available.
pub(super) fn attachment_records(paths: &[PathBuf]) -> Result<Vec<Value>, String> {
    use base64::Engine;
    const LIMIT: u64 = 20 * 1024 * 1024;
    if paths.len() > 6 {
        return Err("A message can carry six attachments.".into());
    }
    let ffmpeg = super::panels::linux_ffmpeg();
    let mut records = vec![];
    for path in paths {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Attachment".into());
        let size = std::fs::metadata(path)
            .map_err(|e| format!("“{name}” can’t be read: {e}"))?
            .len();
        if size > LIMIT {
            return Err(format!(
                "“{name}” is larger than 20 MB, too large to attach."
            ));
        }
        let bytes = std::fs::read(path).map_err(|e| format!("“{name}” can’t be read: {e}"))?;
        let extension = path
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        let image = match extension.as_str() {
            "png" => Some("image/png"),
            "jpg" | "jpeg" => Some("image/jpeg"),
            "gif" => Some("image/gif"),
            "webp" => Some("image/webp"),
            "heic" => Some("image/heic"),
            "svg" => Some("image/svg+xml"),
            _ => None,
        };
        let mut record = json!({"id":pm_kernel::new_id("attachment"),"name":name,"size":size});
        let encoded = || base64::engine::general_purpose::STANDARD.encode(&bytes);
        match (image, std::str::from_utf8(&bytes)) {
            (Some(mime), _) => {
                record["type"] = mime.into();
                record["dataUrl"] = format!("data:{mime};base64,{}", encoded()).into();
            }
            (None, Ok(text)) => {
                record["type"] = "text/plain".into();
                record["content"] = text.into();
            }
            (None, Err(_)) => {
                record["type"] = "application/octet-stream".into();
                record["dataBase64"] = encoded().into();
            }
        }
        let kind = if image.is_some() {
            "image"
        } else if matches!(extension.as_str(), "mov" | "mp4" | "webm" | "m4v") {
            "video"
        } else if matches!(extension.as_str(), "wav" | "mp3" | "m4a" | "aiff" | "flac") {
            "audio"
        } else {
            "document"
        };
        let mime = match extension.as_str() {
            "mov" => Some("video/quicktime"),
            "mp4" | "m4v" => Some("video/mp4"),
            "webm" => Some("video/webm"),
            "mp3" => Some("audio/mpeg"),
            "wav" => Some("audio/wav"),
            "m4a" => Some("audio/mp4"),
            "aiff" => Some("audio/aiff"),
            "flac" => Some("audio/flac"),
            "pdf" => Some("application/pdf"),
            _ => None,
        };
        if let Some(mime) = mime {
            record["type"] = mime.into();
        }
        if kind == "audio" || kind == "video" {
            if let Some(us) = pm_media::probe::probe(path)
                .ok()
                .and_then(|p| p.probe.duration_us)
            {
                let seconds = us.max(0) / 1_000_000;
                record["duration"] = format!("{}:{:02}", seconds / 60, seconds % 60).into();
            }
        }
        if kind == "image" || kind == "video" {
            if let Some((key, file)) =
                crate::media_thumbs::make_attachment(path, kind == "video", ffmpeg.as_deref())
            {
                crate::media_thumbs::register(&key, file);
                record["thumbnail"] = key.into();
            }
        }
        records.push(record);
    }
    Ok(records)
}

fn mime_extension(media_type: &str) -> &'static str {
    match media_type {
        "video/mp4" => "mp4",
        "video/quicktime" => "mov",
        "video/webm" => "webm",
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/tiff" => "tif",
        "image/heic" => "heic",
        "image/avif" => "avif",
        "video/x-matroska" => "mkv",
        "image/webp" => "webp",
        "image/svg+xml" => "svg",
        "audio/wav" | "audio/x-wav" => "wav",
        "audio/mpeg" => "mp3",
        "audio/ogg" => "ogg",
        "audio/flac" => "flac",
        "audio/aac" => "aac",
        "audio/mp4" => "m4a",
        "model/gltf-binary" => "glb",
        "model/gltf+json" => "gltf",
        "model/obj" => "obj",
        "model/fbx" => "fbx",
        "model/ply" | "application/x-ply" => "ply",
        "model/splat" => "splat",
        _ => "bin",
    }
}

fn preview_mime_extension(mime: &str) -> Option<&'static str> {
    let mime = mime.split(';').next()?.trim().to_ascii_lowercase();
    match mime.as_str() {
        "image/tiff" => Some("tiff"),
        "image/bmp" => Some("bmp"),
        "application/pdf" => Some("pdf"),
        "text/plain" => Some("txt"),
        "application/json" => Some("json"),
        other => {
            let extension = mime_extension(other);
            (extension != "bin").then_some(extension)
        }
    }
}

fn image_signature_extension(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => Some("png"),
        [0xff, 0xd8, 0xff, ..] => Some("jpg"),
        [b'G', b'I', b'F', b'8', ..] => Some("gif"),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => Some("webp"),
        _ => None,
    }
}

/// Materialize an attachment payload in the app-lifetime temporary preview
/// cache, exactly as the macOS model does for Quick Look. A preserved absolute
/// source path is used in place; no project file is written.
pub(super) fn attachment_preview_path(record: &Value) -> Result<PathBuf, String> {
    use base64::Engine;
    let name = record["name"].as_str().unwrap_or("Attachment");
    let read_error = || format!("“{name}” could not be opened.");
    let bytes = if let Some(data) = record["dataUrl"].as_str() {
        base64::engine::general_purpose::STANDARD
            .decode(data.split_once(',').ok_or_else(read_error)?.1)
            .map_err(|_| read_error())?
    } else if let Some(data) = record["dataBase64"].as_str() {
        base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|_| read_error())?
    } else if let Some(text) = record["content"].as_str() {
        text.as_bytes().to_vec()
    } else if let Some(path) = record["sourcePath"]
        .as_str()
        .map(PathBuf::from)
        .filter(|p| p.is_absolute() && p.is_file())
    {
        return Ok(path);
    } else {
        return Err(read_error());
    };
    static CACHE: std::sync::OnceLock<std::sync::Mutex<Option<tempfile::TempDir>>> =
        std::sync::OnceLock::new();
    let mut cache = CACHE
        .get_or_init(Default::default)
        .lock()
        .map_err(|_| read_error())?;
    if cache.is_none() {
        *cache = Some(tempfile::tempdir().map_err(|_| read_error())?);
    }
    let data_url_type = record["dataUrl"]
        .as_str()
        .and_then(|url| url.strip_prefix("data:"))
        .and_then(|url| url.split_once(','))
        .map(|(header, _)| header);
    let ext = [record["type"].as_str(), data_url_type]
        .into_iter()
        .flatten()
        .find_map(preview_mime_extension)
        .or_else(|| {
            Path::new(name)
                .extension()
                .and_then(|ext| ext.to_str())
                .filter(|ext| {
                    ext.bytes().all(|c| c.is_ascii_alphanumeric())
                        && ext.bytes().any(|c| c.is_ascii_alphabetic())
                })
        })
        .or_else(|| image_signature_extension(&bytes))
        .unwrap_or("bin");
    let directory = cache.as_ref().unwrap().path();
    let path = directory.join(format!("{}.{}", blake3::hash(&bytes).to_hex(), ext));
    if !path.is_file() {
        use std::io::Write;
        let mut staged = tempfile::NamedTempFile::new_in(directory).map_err(|_| read_error())?;
        staged.write_all(&bytes).map_err(|_| read_error())?;
        staged.persist(&path).map_err(|_| read_error())?;
    }
    Ok(path)
}

#[derive(Clone)]
struct PreviewItem {
    path: PathBuf,
    thumbnail: Option<PathBuf>,
    decodes: bool,
    name: String,
    mime: String,
    size: u64,
}

struct AgentPreview {
    items: Vec<PreviewItem>,
    index: usize,
}

impl AgentPreview {
    fn item(&self) -> Option<&PreviewItem> {
        self.items.get(self.index)
    }

    fn step(&mut self, delta: isize) {
        let len = self.items.len() as isize;
        if len > 0 {
            self.index = ((self.index as isize + delta).rem_euclid(len)) as usize;
        }
    }
}

/// Whether the image path is one GPUI can draw directly. This is checked
/// where the preview payload is prepared, off the UI thread; unsupported or
/// corrupt rasters then use their cached thumbnail or an explicit message
/// rather than painting an empty surface.
fn image_preview_decodes(path: &Path, mime: &str) -> bool {
    let Ok(bytes) = std::fs::read(path) else {
        return false;
    };
    if mime == "image/svg+xml" {
        return pm_media::image::svg::SvgDocument::from_data(&bytes).is_ok();
    }
    matches!(
        mime,
        "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/bmp" | "image/tiff"
    ) && image::load_from_memory(&bytes).is_ok()
}

impl Render for AgentPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = pm_shell::scale();
        let Some(item) = self.item().cloned() else {
            return div().child("No attachment");
        };
        let image = item.mime.starts_with("image/");
        let text = matches!(item.mime.as_str(), "text/plain" | "application/json")
            && item.size <= 256 * 1024;
        let mut body = div()
            .flex_1()
            .min_h_0()
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .bg(rgb(tokens.colors.viewer));
        if image && item.decodes {
            body = body.child(
                img(item.path.clone())
                    .max_w_full()
                    .max_h_full()
                    .object_fit(gpui::ObjectFit::Contain),
            );
        } else if image {
            let mut fallback = div()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(tokens.space.sm));
            if let Some(thumbnail) = item.thumbnail.clone() {
                fallback = fallback.child(
                    img(thumbnail)
                        .w(px(112.))
                        .h(px(112.))
                        .object_fit(gpui::ObjectFit::Cover),
                );
            } else {
                fallback = fallback.child(div().text_size(px(32.)).child("Image"));
            }
            body = body.child(fallback.child(
                div()
                    .text_size(px(tokens.typography.body))
                    .text_color(rgb(tokens.colors.secondary))
                    .child(if item.thumbnail.is_some() {
                        "This image can’t be decoded at full size on Linux; showing its thumbnail."
                    } else {
                        "This image can’t be decoded on Linux."
                    }),
            ));
        } else if text {
            let excerpt = std::fs::read(&item.path)
                .ok()
                .map(|bytes| {
                    String::from_utf8_lossy(&bytes[..bytes.len().min(16_000)]).into_owned()
                })
                .unwrap_or_default();
            body = body.child(
                div()
                    .size_full()
                    .p(px(tokens.space.lg))
                    .text_size(px(tokens.typography.body))
                    .text_color(rgb(tokens.colors.text))
                    .child(excerpt),
            );
        } else {
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(tokens.space.sm))
                    .child(div().text_size(px(32.)).child("Attachment"))
                    .child(
                        div()
                            .text_size(px(tokens.typography.body))
                            .text_color(rgb(tokens.colors.secondary))
                            .child("This attachment type has no in-app preview on Linux yet."),
                    ),
            );
        }
        let many = self.items.len() > 1;
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(tokens.colors.window))
            .text_color(rgb(tokens.colors.text))
            .child(
                div()
                    .h(px(tokens.metrics.menu_row))
                    .flex()
                    .items_center()
                    .px(px(tokens.space.md))
                    .border_b_1()
                    .border_color(rgb(tokens.colors.hairline))
                    .child(div().flex_1().truncate().child(item.name.clone()))
                    .when(many, |row| {
                        row.child(
                            div()
                                .id("preview-previous")
                                .px(px(tokens.space.sm))
                                .cursor_pointer()
                                .child("‹")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.step(-1);
                                    cx.notify();
                                })),
                        )
                        .child(format!("{} / {}", self.index + 1, self.items.len()))
                        .child(
                            div()
                                .id("preview-next")
                                .px(px(tokens.space.sm))
                                .cursor_pointer()
                                .child("›")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.step(1);
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .child(body)
            .child(
                div()
                    .px(px(tokens.space.md))
                    .py(px(tokens.space.sm))
                    .border_t_1()
                    .border_color(rgb(tokens.colors.hairline))
                    .text_size(px(tokens.typography.label))
                    .text_color(rgb(tokens.colors.secondary))
                    .child(format!("{} · {} bytes", item.mime, item.size)),
            )
    }
}

fn preview_items(record: &Value) -> Result<(Vec<PreviewItem>, usize), String> {
    let make = |item: &Value| -> Result<PreviewItem, String> {
        let path = attachment_preview_path(item)?;
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let mime = item["type"]
            .as_str()
            .unwrap_or("application/octet-stream")
            .to_owned();
        let thumbnail = item["thumbnail"]
            .as_str()
            .and_then(crate::media_thumbs::resolve)
            .filter(|path| path.is_file());
        let decodes = mime.starts_with("image/") && image_preview_decodes(&path, &mime);
        Ok(PreviewItem {
            path,
            thumbnail,
            decodes,
            name: item["name"].as_str().unwrap_or("Attachment").to_owned(),
            mime,
            size,
        })
    };
    if let Some(items) = record["previewItems"].as_array()
        && !items.is_empty()
    {
        let requested = record["previewIndex"].as_u64().unwrap_or(0) as usize;
        let mut files = Vec::with_capacity(items.len());
        let mut index = 0usize;
        for (i, item) in items.iter().enumerate() {
            match make(item) {
                Ok(file) => {
                    if i == requested {
                        index = files.len();
                    }
                    files.push(file);
                }
                Err(message) if i == requested => return Err(message),
                Err(_) => {}
            }
        }
        if files.is_empty() {
            return Err("None of these attachments could be opened.".into());
        }
        let index = index.min(files.len() - 1);
        Ok((files, index))
    } else {
        Ok((vec![make(record)?], 0))
    }
}

fn iso_media_header(head: &[u8]) -> bool {
    let Some(atom) = head.get(4..8) else {
        return false;
    };
    if atom != b"ftyp" {
        // Older QuickTime files may begin directly with one of these atoms.
        return matches!(atom, b"moov" | b"mdat" | b"wide" | b"free");
    }
    // HEIC/HEIF and AVIF stills are ISO files too, but they are not the
    // video/audio documents this route means to pass to the desktop opener.
    !matches!(
        head.get(8..12),
        Some(
            b"avif"
                | b"avis"
                | b"mif1"
                | b"mif2"
                | b"msf1"
                | b"heic"
                | b"heix"
                | b"heim"
                | b"heis"
                | b"hevc"
                | b"hevx"
                | b"hevm"
                | b"hevs"
        )
    )
}

fn media_content_matches(path: &Path, extension: &str) -> bool {
    use std::io::Read as _;
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    let mut head = Vec::new();
    if file.take(64 * 1024).read_to_end(&mut head).is_err() {
        return false;
    }
    let head = &head[..];
    use pm_media::image::ImageFormat;
    match extension {
        "png" => pm_media::image::sniff(head) == ImageFormat::Png,
        "jpg" | "jpeg" => pm_media::image::sniff(head) == ImageFormat::Jpeg,
        "gif" => pm_media::image::sniff(head) == ImageFormat::Gif,
        "webp" => pm_media::image::sniff(head) == ImageFormat::WebP,
        "bmp" => pm_media::image::sniff(head) == ImageFormat::Bmp,
        "tif" | "tiff" => pm_media::image::sniff(head) == ImageFormat::Tiff,
        "svg" => pm_media::image::svg::sniff(head),
        "mp4" | "mov" | "m4v" | "m4a" => iso_media_header(head),
        "webm" | "mkv" => head.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]),
        "wav" => head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WAVE"),
        "mp3" => {
            head.starts_with(b"ID3")
                || head
                    .get(..2)
                    .is_some_and(|b| b[0] == 0xff && (b[1] & 0xe0) == 0xe0)
        }
        "aac" => head
            .get(..2)
            .is_some_and(|b| b[0] == 0xff && (b[1] & 0xf6) == 0xf0),
        "flac" => head.starts_with(b"fLaC"),
        "ogg" => head.starts_with(b"OggS"),
        _ => false,
    }
}

/// Linux's counterpart of macOS `media_document`: a canonical regular file
/// with no execute bit and media bytes matching its extension. This is checked
/// again at open time, even though the shared model already proved the reply named it.
fn media_document(path: &Path) -> Result<PathBuf, &'static str> {
    use std::os::unix::fs::PermissionsExt;
    const MOVED: &str = "That file couldn’t be found. It may have moved.";
    const REFUSED: &str = "That file isn’t an image, video or sound, so it wasn’t opened.";
    let resolved = std::fs::canonicalize(path).map_err(|_| MOVED)?;
    let metadata = std::fs::symlink_metadata(&resolved).map_err(|_| MOVED)?;
    if !metadata.is_file() || metadata.permissions().mode() & 0o111 != 0 {
        return Err(REFUSED);
    }
    let extension = resolved
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let media = matches!(
        extension.as_str(),
        "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "webp"
            | "bmp"
            | "tif"
            | "tiff"
            | "svg"
            | "mp4"
            | "mov"
            | "m4v"
            | "webm"
            | "mkv"
            | "wav"
            | "mp3"
            | "m4a"
            | "aac"
            | "flac"
            | "ogg"
    );
    (media && media_content_matches(&resolved, &extension))
        .then_some(resolved)
        .ok_or(REFUSED)
}

fn report_agent_error(editor: &mut Editor, message: String, cx: &mut Context<Editor>) {
    editor.message(format!("Agent: {message}"), cx);
}

impl Editor {
    /// Pause or resume this project's agent tools at the MCP fence. A paused
    /// run's current call may finish, but the next call waits instead of
    /// entering the session; Stop also clears the pause so cancellation is not
    /// hidden behind it.
    pub(super) fn agent_pause_command(&mut self, cx: &mut Context<Self>) -> bool {
        let (Some(session), Some((host, _))) = (&self.session, &self.mcp) else {
            return false;
        };
        let Some(runtime) = self
            .panels
            .application
            .as_ref()
            .map(|mounted| mounted.runtime.clone())
        else {
            return false;
        };
        if !runtime.agent_status().0 {
            return false;
        }
        let paused = host.toggle_pause(&session.project);
        self.message(
            if paused {
                "Agent paused"
            } else {
                "Agent resumed"
            },
            cx,
        );
        true
    }

    pub(super) fn agent_stop_command(&mut self, cx: &mut Context<Self>) -> bool {
        let (Some(session), Some((host, _))) = (&self.session, &self.mcp) else {
            return false;
        };
        host.resume_project(&session.project);
        let Some(runtime) = self
            .panels
            .application
            .as_ref()
            .map(|mounted| mounted.runtime.clone())
        else {
            return false;
        };
        let Some(thread) = runtime.agent_current_thread() else {
            return false;
        };
        if !runtime.agent_status().0 {
            return false;
        }
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    runtime.agent_thread_control(
                        "thread_cancel",
                        &json!({"threadId":thread,"callerAccess":"project"}),
                    )
                })
                .await;
            let _ = this.update(cx, |editor, cx| {
                let message = match result {
                    Ok(_) => "Agent stopped".into(),
                    Err(error) => error,
                };
                editor.message(message, cx);
            });
        })
        .detach();
        true
    }

    /// Agent questions belong to the floating Agent window while one is open;
    /// embedded or absent panels use the editor.
    fn agent_question_owner(&self, cx: &mut Context<Self>) -> WindowRef {
        self.panels
            .windows
            .get("agent")
            .and_then(|handle| {
                let key = handle.window_id().as_u64();
                cx.windows()
                    .into_iter()
                    .any(|window| window.window_id().as_u64() == key)
                    .then(|| WindowRef::new(key))
            })
            .unwrap_or_else(|| self.window_ref())
    }

    pub(super) fn agent_consent_request(
        &mut self,
        runtime: Arc<Builtins>,
        effect: u64,
        cx: &mut Context<Self>,
    ) {
        let alert = Alert::new(
            "Give the agent full access?",
            "It can run commands and edit files anywhere on this computer without asking. Choose this only for work you trust.",
            vec![
                Button::new("Allow Full Access", true).default(),
                Button::new("Cancel", false).cancel(),
            ],
        )
        .critical();
        let owner = self.agent_question_owner(cx);
        let answer = self.alert_host.show(&owner, alert, cx).answer;
        cx.spawn(async move |this, cx| {
            let accepted = answer
                .recv()
                .await
                .ok()
                .flatten()
                .is_some_and(|outcome| outcome.action);
            let result = cx
                .background_executor()
                .spawn(async move { runtime.agent_consent(effect, accepted) })
                .await;
            if let Err(message) = result {
                let _ = this.update(cx, |editor, cx| report_agent_error(editor, message, cx));
            }
        })
        .detach();
    }

    pub(super) fn agent_delete_request(
        &mut self,
        runtime: Arc<Builtins>,
        input: &Value,
        cx: &mut Context<Self>,
    ) {
        let thread = input["thread"].as_str().unwrap_or_default().to_owned();
        let title = input["title"].as_str().unwrap_or("this thread");
        let detail = if input["busy"] == true {
            "This stops its run and removes the thread’s history. This cannot be undone."
        } else {
            "This removes the thread’s history. This cannot be undone."
        };
        let detail = if input["subthreads"].as_u64().unwrap_or(0) > 0 {
            format!("{detail} This includes its subthreads.")
        } else {
            detail.to_owned()
        };
        let alert = Alert::new(
            format!("Delete “{title}”?"),
            detail,
            vec![
                Button::new("Delete Thread", true).default().destructive(),
                Button::new("Cancel", false).cancel(),
            ],
        );
        let answer = self.alert_host.show(&self.window_ref(), alert, cx).answer;
        cx.spawn(async move |this, cx| {
            if answer
                .recv()
                .await
                .ok()
                .flatten()
                .is_none_or(|outcome| !outcome.action)
            {
                return;
            }
            let outcome = cx
                .background_executor()
                .spawn(async move { runtime.agent_delete_thread(&thread) })
                .await;
            if let Err(message) = outcome {
                let _ = this.update(cx, |editor, cx| report_agent_error(editor, message, cx));
            }
        })
        .detach();
    }

    pub(super) fn agent_attach_request(&mut self, runtime: Arc<Builtins>, cx: &mut Context<Self>) {
        let target = self
            .session
            .as_ref()
            .map(|session| session.project.clone())
            .zip(runtime.agent_current_thread());
        let Some((project, thread)) = target else {
            report_agent_error(self, "The attachment's thread is unavailable.".into(), cx);
            return;
        };
        let chosen = crate::platform::linux::io(cx).pick(
            &self.window_ref(),
            PickKind::Files {
                extensions: vec![],
                multiple: true,
                folders: false,
            },
        );
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = chosen.recv().await else {
                return;
            };
            if paths.is_empty() {
                return;
            }
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let records = attachment_records(&paths)?;
                    runtime.agent_attach_for(&project, &thread, records)
                })
                .await;
            if let Err(message) = outcome {
                let _ = this.update(cx, |editor, cx| report_agent_error(editor, message, cx));
            }
        })
        .detach();
    }

    pub(super) fn agent_attach_input_request(
        &mut self,
        runtime: Arc<Builtins>,
        input: &Value,
        cx: &mut Context<Self>,
    ) {
        let paths: Vec<PathBuf> = input["paths"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(Into::into)
            .collect();
        let project = input["project"].as_str().unwrap_or_default().to_owned();
        let thread = input["thread"].as_str().unwrap_or_default().to_owned();
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let records = attachment_records(&paths)?;
                    runtime.agent_attach_for(&project, &thread, records)
                })
                .await;
            if let Err(message) = outcome {
                let _ = this.update(cx, |editor, cx| report_agent_error(editor, message, cx));
            }
        })
        .detach();
    }

    pub(super) fn agent_preview_request(&mut self, input: Value, cx: &mut Context<Self>) {
        let resolved = cx.background_spawn(async move { preview_items(&input) });
        cx.spawn(async move |this, cx| match resolved.await {
            Ok((items, index)) => {
                let opened = cx.update(|cx| {
                    cx.open_window(
                        gpui::WindowOptions {
                            window_bounds: Some(gpui::WindowBounds::Windowed(
                                gpui::Bounds::centered(None, size(px(720.), px(520.)), cx),
                            )),
                            kind: gpui::WindowKind::Floating,
                            window_decorations: Some(gpui::WindowDecorations::Server),
                            app_id: Some(pm_shell::linux::APP_ID.into()),
                            ..Default::default()
                        },
                        |window, cx| {
                            window.set_window_title("Attachment Preview");
                            cx.new(|_| AgentPreview { items, index })
                        },
                    )
                });
                if opened.is_err() {
                    let _ = this.update(cx, |editor, cx| {
                        report_agent_error(
                            editor,
                            "The attachment preview couldn't be shown.".into(),
                            cx,
                        )
                    });
                }
            }
            Err(message) => {
                let _ = this.update(cx, |editor, cx| report_agent_error(editor, message, cx));
            }
        })
        .detach();
    }

    pub(super) fn agent_media_request(&mut self, input: Value, cx: &mut Context<Self>) {
        let path = input["path"].as_str().unwrap_or_default().to_owned();
        let reveal = input["reveal"] == true;
        if input["remote"] == true {
            if !(pm_services::surfaces::agent_reply::safe_link(&path)
                && crate::platform::linux::io(cx).open_url(&path) == OpenOutcome::HandedOff)
            {
                report_agent_error(self, "That address couldn’t be opened.".into(), cx);
            }
            return;
        }
        let resolved = cx.background_spawn(async move { media_document(Path::new(&path)) });
        cx.spawn(async move |this, cx| {
            let outcome = match resolved.await {
                Ok(file) => this
                    .update(cx, |_, cx| {
                        let platform = crate::platform::linux::io(cx);
                        if reveal {
                            platform.reveal(&file);
                            Ok(())
                        } else if platform.open_document(&file) != OpenOutcome::HandedOff {
                            Err("No application on this computer opens that file.")
                        } else {
                            Ok(())
                        }
                    })
                    .unwrap_or(Err("The workspace closed.")),
                Err(message) => Err(message),
            };
            if let Err(message) = outcome {
                let _ = this.update(cx, |editor, cx| {
                    report_agent_error(editor, message.to_owned(), cx)
                });
            }
        })
        .detach();
    }

    pub(super) fn agent_settings_request(
        &mut self,
        runtime: Arc<Builtins>,
        cx: &mut Context<Self>,
    ) {
        let plans = runtime
            .agent_accounts()
            .is_some_and(|accounts| match accounts.aero() {
                pm_agents::inference::Standing::Free(_) => true,
                pm_agents::inference::Standing::Ready { billing, .. } => billing.out_of_credits(),
                _ => false,
            });
        let section = if plans { "account" } else { "providers" };
        self.open_panel_window("settings", None, cx);
        if let Ok(ticket) = runtime.panel_act("settings", &json!({"select":section})) {
            cx.background_spawn(async move {
                let _ = ticket.await;
            })
            .detach();
        }
    }
    pub(super) fn agent_pick_region_request(
        &mut self,
        _runtime: Arc<Builtins>,
        input: &Value,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        let (Some(project), Some(thread)) = (input["project"].as_str(), input["thread"].as_str())
        else {
            return Err("The attachment's thread is unavailable.".into());
        };
        if self.region_pick.is_some() {
            return Ok(Value::Null);
        }
        if self.published.is_none() || self.viewer.model.is_none() {
            return Err("Open a composition before selecting a viewer region.".into());
        }
        let document = self
            .session
            .as_ref()
            .map(|session| session.project.clone())
            .zip(self.published.as_ref().map(|p| p.snapshot.doc_id));
        self.region_pick = Some(super::RegionPick {
            project: project.to_owned(),
            thread: thread.to_owned(),
            document,
            start: None,
            current: None,
        });
        self.message(
            "Drag over the viewer to select a region; right-click cancels",
            cx,
        );
        cx.notify();
        Ok(Value::Null)
    }

    pub(super) fn region_pick_down(&mut self, at: [f64; 2], cx: &mut Context<Self>) {
        if let Some(pick) = &mut self.region_pick {
            pick.start = Some(at);
            pick.current = Some(at);
            cx.notify();
        }
    }

    pub(super) fn region_pick_move(&mut self, at: [f64; 2], cx: &mut Context<Self>) {
        if let Some(pick) = &mut self.region_pick
            && pick.start.is_some()
        {
            pick.current = Some(at);
            cx.notify();
        }
    }

    pub(super) fn region_pick_cancel(&mut self, cx: &mut Context<Self>) {
        if self.region_pick.take().is_some() {
            self.message("Region selection cancelled", cx);
            cx.notify();
        }
    }

    pub(super) fn region_pick_up(&mut self, at: [f64; 2], cx: &mut Context<Self>) {
        let Some(mut pick) = self.region_pick.take() else {
            return;
        };
        if pick.start.is_none() {
            cx.notify();
            return;
        }
        pick.current = Some(at);
        let Some(rect) = pick.rect() else {
            cx.notify();
            return;
        };
        self.attach_region_capture(rect, &pick, cx);
        cx.notify();
    }

    /// Attach the selected viewer region as real composition pixels read back
    /// through the settled-frame contract. No picture is substituted when the
    /// contract refuses: the person is told why and nothing is attached.
    fn attach_region_capture(
        &mut self,
        rect: (f64, f64, f64, f64),
        pick: &super::RegionPick,
        cx: &mut Context<Self>,
    ) {
        let finish = |editor: &mut Self, message: String, cx: &mut Context<Self>| {
            report_agent_error(editor, message, cx);
        };
        let Some(published) = self.published.clone() else {
            finish(
                self,
                "Open a composition before selecting a viewer region.".into(),
                cx,
            );
            return;
        };
        if let Some((project, document)) = &pick.document {
            let now = self
                .session
                .as_ref()
                .map(|session| session.project.clone())
                .zip(self.published.as_ref().map(|p| p.snapshot.doc_id));
            if now.as_ref() != Some(&(project.clone(), *document)) {
                finish(
                    self,
                    "The document changed before region selection. Select the region again.".into(),
                    cx,
                );
                return;
            }
        }
        let Some(model) = self.viewer.model.as_ref() else {
            finish(self, "The viewer is unavailable.".into(), cx);
            return;
        };
        let Some(frame) = self.viewer.frame(model, self.viewer.stage) else {
            finish(self, "The viewer frame is unavailable.".into(), cx);
            return;
        };
        let ruler = if self.viewer.rulers {
            f64::from(pm_shell::scale().metrics.viewer_ruler)
        } else {
            0.
        };
        let stage = self.viewer.stage;
        let visible_picture = (
            f32::from(stage.origin.x) as f64 + ruler,
            f32::from(stage.origin.y) as f64 + ruler,
            (f32::from(stage.size.width) as f64 - ruler).max(0.),
            (f32::from(stage.size.height) as f64 - ruler).max(0.),
        );
        let region = crate::region_attach::composition_region_in_visible(
            rect,
            (
                f32::from(frame.origin.x) as f64,
                f32::from(frame.origin.y) as f64,
            ),
            frame.scale,
            frame.size,
            visible_picture,
        );
        let Some(region) = region else {
            finish(self, "Select a region of the viewer picture.".into(), cx);
            return;
        };
        let Some(capture_size) = crate::region_attach::composition_capture_size(frame.size) else {
            finish(self, "The viewer composition size is invalid.".into(), cx);
            return;
        };
        let Some(viewer_runtime) = self.ensure_viewer_runtime() else {
            finish(self, "The viewer runtime is unavailable.".into(), cx);
            return;
        };
        if !viewer_runtime.capabilities().settled_frame_capture {
            finish(
                self,
                "Settled frame capture is unavailable in this Linux runtime.".into(),
                cx,
            );
            return;
        }
        let captured_time = self.time;
        let captured_ticks = self.time_to_ticks(captured_time);
        let (layers, unavailable) =
            crate::region_attach::region_layers(&published, Some(region), captured_time);
        let stage = self.viewer.stage;
        let (sx, sy, sw, sh) = (
            f32::from(stage.origin.x) as f64,
            f32::from(stage.origin.y) as f64,
            f32::from(stage.size.width) as f64,
            f32::from(stage.size.height) as f64,
        );
        let panels = if rect.0 <= sx + sw
            && rect.0 + rect.2 >= sx
            && rect.1 <= sy + sh
            && rect.1 + rect.3 >= sy
        {
            vec![json!({"panelId":"viewer","title":"Viewer","area":[sx,sy,sw,sh]})]
        } else {
            vec![]
        };
        let target_context = json!({
            "projectId": self.session.as_ref().map(|session| &session.project),
            "documentId": Some(published.snapshot.doc_id),
            "revision": Some(published.revision()),
            "windowId": self.window_key,
            "compositionId": published.snapshot.render_comp().as_str(),
            "time": captured_time,
            "compositionTime": captured_time,
            "panelId": "viewer",
            "coordinateSpace": "composition-pixels",
            "area": [region.0, region.1, region.2, region.3],
            "windowArea": [rect.0, rect.1, rect.2, rect.3],
            "panels": panels,
            "selection": published.selection.layers(),
            "layersUnderBox": layers,
            "layerHitMethod": "transformed-bounds intersection",
            "unavailableLayerBounds": unavailable,
        });
        let clock = crate::region_attach::clock(captured_time);
        let caption = format!("Viewer · {clock}");
        let current_capture = {
            let capture_kernel = self.kernel.clone();
            let captured_publication = published.clone();
            move || {
                capture_kernel
                    .published(&captured_publication.project)
                    .is_some_and(|now| {
                        now.snapshot.doc_id == captured_publication.snapshot.doc_id
                            && now.revision() == captured_publication.revision()
                            && now.snapshot.open_comp() == captured_publication.snapshot.open_comp()
                    })
            }
        };
        if !current_capture() {
            finish(
                self,
                "The document changed during region selection. Select the region again.".into(),
                cx,
            );
            return;
        }
        let Some(agent_runtime) = self
            .panels
            .application
            .as_ref()
            .map(|mounted| mounted.runtime.clone())
        else {
            finish(self, "The Agent panel closed.".into(), cx);
            return;
        };
        let (project, thread) = (pick.project.clone(), pick.thread.clone());
        let composition_size = frame.size;
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    if !current_capture() {
                        return Err(
                            "The document changed before region capture. Select the region again."
                                .to_owned(),
                        );
                    }
                    let frame = viewer_runtime
                        .capture_settled_frame(pm_engine_service::runtime::SettledFrameRequest {
                            time: captured_ticks,
                            size: capture_size,
                            timeout: Duration::from_secs(5),
                        })
                        .map_err(|error| error.to_string())?;
                    let record = crate::region_attach::captured_region_record(
                        &frame,
                        composition_size,
                        region,
                        target_context,
                        &caption,
                        captured_time,
                    )?;
                    if !current_capture() {
                        return Err(
                            "The document changed during region capture. Select the region again."
                                .to_owned(),
                        );
                    }
                    agent_runtime.agent_attach_for(&project, &thread, vec![record])
                })
                .await;
            if let Err(message) = outcome {
                let _ = this.update(cx, |editor, cx| report_agent_error(editor, message, cx));
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::{
        attachment_preview_path, attachment_records, image_preview_decodes, media_document,
    };
    use serde_json::json;
    use std::path::Path;

    fn write_png(path: &Path) {
        let file = std::fs::File::create(path).unwrap();
        let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), 1, 1);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&[0, 0, 0]).unwrap();
        writer.finish().unwrap();
    }

    #[test]
    fn chosen_files_become_main_shaped_attachment_records() {
        let dir = tempfile::tempdir().unwrap();
        let (png, text, data) = (
            dir.path().join("Frame.PNG"),
            dir.path().join("notes.md"),
            dir.path().join("blob.bin"),
        );
        std::fs::write(&png, [0x89, b'P', b'N', b'G']).unwrap();
        std::fs::write(&text, "hello").unwrap();
        std::fs::write(&data, [0xff, 0xfe, 0x00]).unwrap();
        let records = attachment_records(&[png, text, data]).unwrap();
        assert_eq!(records[0]["type"], "image/png");
        assert!(
            records[0]["dataUrl"]
                .as_str()
                .unwrap()
                .starts_with("data:image/png;base64,iVBORw")
        );
        assert_eq!(records[1]["content"], "hello");
        assert_eq!(records[2]["dataBase64"], "//4A");
        assert!(
            records
                .iter()
                .all(|r| r["id"].is_string() && r["size"].is_u64())
        );
    }

    #[test]
    fn attachment_limits_are_the_shared_models_limits() {
        let dir = tempfile::tempdir().unwrap();
        let paths: Vec<_> = (0..7)
            .map(|index| {
                let path = dir.path().join(format!("{index}.txt"));
                std::fs::write(&path, "x").unwrap();
                path
            })
            .collect();
        assert!(attachment_records(&paths).unwrap_err().contains("six"));
        let large = dir.path().join("large.bin");
        std::fs::write(&large, vec![0; 20 * 1024 * 1024 + 1]).unwrap();
        assert!(attachment_records(&[large]).unwrap_err().contains("20 MB"));
    }

    #[test]
    fn attachment_previews_keep_original_bytes_and_report_missing_payloads() {
        let record = json!({"id":"preview","name":"Notes.txt","content":"hello"});
        let file = attachment_preview_path(&record).unwrap();
        assert_eq!(std::fs::read(file).unwrap(), b"hello");
        assert!(
            attachment_preview_path(&json!({"name":"Missing.png"}))
                .unwrap_err()
                .contains("Missing.png")
        );
        assert!(attachment_preview_path(&json!({"name":"Bad.png","dataBase64":"%%%"})).is_err());
    }

    #[test]
    fn agent_media_documents_refuse_executables_and_non_media() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().join("image.png");
        write_png(&image);
        assert_eq!(
            media_document(&image).unwrap(),
            image.canonicalize().unwrap()
        );
        let video = dir.path().join("video.mp4");
        std::fs::write(&video, b"\x00\x00\x00\x18ftypisom\x00\x00\x00\x00").unwrap();
        assert_eq!(
            media_document(&video).unwrap(),
            video.canonicalize().unwrap()
        );
        let quicktime = dir.path().join("legacy.mov");
        std::fs::write(&quicktime, b"\x00\x00\x00\x18moovlegacy").unwrap();
        assert_eq!(
            media_document(&quicktime).unwrap(),
            quicktime.canonicalize().unwrap()
        );
        let still = dir.path().join("still.mp4");
        std::fs::write(&still, b"\x00\x00\x00\x18ftypheic").unwrap();
        assert!(media_document(&still).is_err());
        let executable = dir.path().join("executable.mp4");
        std::fs::write(&executable, b"\x00\x00\x00\x18ftypisom\x00\x00\x00\x00").unwrap();
        let mut permissions = std::fs::metadata(&executable).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&executable, permissions).unwrap();
        assert!(media_document(&executable).is_err());
        let document = dir.path().join("notes.txt");
        std::fs::write(&document, b"text").unwrap();
        assert!(media_document(&document).is_err());
        let mislabeled = dir.path().join("mislabeled.png");
        std::fs::write(&mislabeled, b"not an image").unwrap();
        assert!(media_document(&mislabeled).is_err());
    }

    #[test]
    fn image_preview_decode_is_checked_before_the_full_image_branch() {
        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().join("image.png");
        write_png(&image);
        assert!(image_preview_decodes(&image, "image/png"));
        std::fs::write(&image, b"not an image").unwrap();
        assert!(!image_preview_decodes(&image, "image/png"));
        assert!(!image_preview_decodes(&image, "image/heic"));
        let svg = dir.path().join("image.svg");
        std::fs::write(
            &svg,
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"/>"#,
        )
        .unwrap();
        assert!(image_preview_decodes(&svg, "image/svg+xml"));
        std::fs::write(&svg, "<svg").unwrap();
        assert!(!image_preview_decodes(&svg, "image/svg+xml"));
    }
}
