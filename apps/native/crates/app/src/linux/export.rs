//! Linux export delivery: destinations, the render queue and frozen retries.
use super::{Editor, engine};
use gpui::{AppContext as _, Context, PathPromptOptions, PromptButton, PromptLevel};
use pm_builtins::Builtins;
use pm_export::{Overwrite, atomic::AtomicOutput};
use pm_kernel::{
    Published,
    project_io::{FileVersion, MediaEntry, MediaSource, MediaTable},
};
use pm_promedia::export_panel::{Format, Options};
use serde_json::{Value, json};
use std::{
    future::Future,
    pin::Pin,
    path::{Path, PathBuf},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

#[derive(Clone)]
pub(super) struct ActiveExport {
    pub cancel: Arc<AtomicBool>,
    queue: Arc<OnceLock<u64>>,
}

impl ActiveExport {
    fn new() -> Self {
        Self {
            cancel: Arc::new(AtomicBool::new(false)),
            queue: Arc::new(OnceLock::new()),
        }
    }


}

#[derive(Clone)]
pub(super) struct ExportDestination {
    pub path: PathBuf,
}

#[derive(Clone)]
pub(super) struct FrozenExport {
    publication: Arc<Published>,
    queue: Option<u64>,
    options: Options,
    media_table: MediaTable,
    playhead: f64,
    destination: PathBuf,
    replace: bool,
    name: String,
}

impl FrozenExport {
    fn record(&self) -> Result<Value, String> {
        let root = self
            .publication
            .snapshot
            .root()
            .ok_or("Missing queued composition")?;
        Ok(json!({
            "name": self.name,
            "project": self.publication.project,
            "document": pm_model::json::to_canonical_string(root),
            "options": self.options,
            "media": media_entries_record(&self.media_table)?,
            "playhead": self.playhead,
            "destination": self.destination,
            "replace": self.replace,
        }))
    }

    fn restore(record: &Value, template: &Published, id: u64) -> Result<Self, String> {
        let mut publication = template.clone();
        let document = pm_model::json::parse(
            record["document"]
                .as_str()
                .ok_or("Missing queued composition")?,
        )
        .map_err(|error| error.to_string())?;
        publication.snapshot.document = Arc::new(pm_model::Document::from_root(
            Some(pm_model::Node::from_value(document, 0)),
            0,
        ));
        publication.snapshot.revision = 0;
        publication.project = record["project"].as_str().unwrap_or_default().into();
        let name = record["name"].as_str().unwrap_or("Untitled").to_owned();
        Ok(Self {
            publication: Arc::new(publication),
            queue: Some(id),
            options: serde_json::from_value(record["options"].clone())
                .map_err(|error| error.to_string())?,
            media_table: restore_media_entries(&record["media"])?,
            playhead: record["playhead"].as_f64().unwrap_or(0.),
            destination: serde_json::from_value(record["destination"].clone())
                .map_err(|error| error.to_string())?,
            replace: record["replace"] == true,
            name,
        })
    }
}

fn media_entries_record(table: &MediaTable) -> Result<Value, String> {
    let mut entries = Vec::new();
    for entry in table.iter() {
        let source = match &entry.source {
            MediaSource::Embedded {
                file,
                offset,
                length,
                sha256,
            } => json!({
                "kind": "embedded",
                "path": file.path,
                "hash": file.hash,
                "offset": offset,
                "length": length,
                "sha256": sha256,
            }),
            MediaSource::File {
                path,
                length,
                sha256,
            } => json!({
                "kind": "file",
                "path": path,
                "length": length,
                "sha256": sha256,
            }),
            MediaSource::Memory(bytes) => json!({
                "kind": "memory",
                "bytes": bytes.as_ref(),
            }),
        };
        entries.push(json!({
            "id": entry.id.to_string(),
            "type": entry.media_type.to_string(),
            "revision": entry.revision.to_string(),
            "source": source,
        }));
    }
    Ok(Value::Array(entries))
}

fn restore_media_entries(value: &Value) -> Result<MediaTable, String> {
    let mut table = MediaTable::default();
    let entries = value
        .as_array()
        .ok_or("Queued export media is missing")?;
    for item in entries {
        let source = item
            .get("source")
            .ok_or("Queued export media source is missing")?;
        let source = match source["kind"].as_str() {
            Some("embedded") => {
                let path = PathBuf::from(
                    source["path"]
                        .as_str()
                        .ok_or("Queued embedded media has no file")?,
                );
                let version = FileVersion::read(&path)
                    .map_err(|error| error.to_string())?
                    .ok_or("Queued embedded media project is missing")?;
                let hash = source["hash"].as_str().unwrap_or_default();
                if version.hash != hash {
                    return Err("The project containing queued media changed on disk".into());
                }
                MediaSource::Embedded {
                    file: Arc::new(version),
                    offset: source["offset"].as_u64().ok_or("Invalid media offset")?,
                    length: source["length"].as_u64().ok_or("Invalid media length")?,
                    sha256: source["sha256"].as_str().map(str::to_owned),
                }
            }
            Some("file") => MediaSource::File {
                path: PathBuf::from(
                    source["path"]
                        .as_str()
                        .ok_or("Queued media has no file")?,
                ),
                length: source["length"].as_u64().ok_or("Invalid media length")?,
                sha256: source["sha256"].as_str().map(str::to_owned),
            },
            Some("memory") => {
                let bytes: Vec<u8> = serde_json::from_value(source["bytes"].clone())
                    .map_err(|error| error.to_string())?;
                MediaSource::Memory(Arc::from(bytes.into_boxed_slice()))
            }
            _ => return Err("Unknown queued media source".into()),
        };
        table.insert(MediaEntry {
            id: item["id"].as_str().unwrap_or_default().into(),
            media_type: item["type"].as_str().unwrap_or_default().into(),
            revision: item["revision"].as_str().unwrap_or_default().into(),
            source,
        });
    }
    Ok(table)
}

fn publish_queue(queue: &crate::render_queue::Queue, runtime: &Builtins) {
    let _ = runtime.observe_render_queue(queue.projection());
}

fn format_key(format: Format) -> &'static str {
    match format {
        Format::Prores => "prores",
        Format::Mp4 => "mp4",
        Format::Webm => "webm",
        Format::Png => "png",
        Format::Still => "still",
        Format::Json => "json",
    }
}

fn project_name(published: &Published) -> String {
    published
        .snapshot
        .root()
        .and_then(|root| root.get("name"))
        .and_then(|name| name.to_value().as_str().map(str::to_owned))
        .unwrap_or_else(|| "Untitled".into())
        .replace(['/', '\0'], "_")
}

fn absolute_path(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("/"))
            .join(path)
    }
}

fn fixed_destination(mut path: PathBuf, format: Format) -> PathBuf {
    path = absolute_path(&path);
    let extension = format.extension();
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case(extension))
    {
        let mut name = path.file_name().unwrap_or_default().to_owned();
        name.push(format!(".{extension}"));
        path.set_file_name(name);
    }
    path
}

/// The export path picker. PNG sequences choose their parent folder, then
/// use the suggested sequence folder inside it, matching the desktop export.
fn export_destination_prompt(
    directory: &Path,
    suggested: &str,
    folder: bool,
    cx: &mut Context<Editor>,
) -> Pin<Box<dyn Future<Output = Result<Option<PathBuf>, String>>>> {
    if folder {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose PNG Sequence Folder".into()),
        });
        let suggested = suggested.to_owned();
        Box::pin(async move {
            let picked = match picked.await {
                Ok(picked) => picked.map_err(|error| error.to_string()),
                Err(_) => Err("The folder picker closed".into()),
            };
            picked.map(|paths| {
                paths
                    .and_then(|paths| paths.into_iter().next())
                    .map(|parent| parent.join(suggested))
            })
        })
    } else {
        let picked = cx.prompt_for_new_path(directory, Some(suggested));
        Box::pin(async move {
            match picked.await {
                Ok(picked) => picked.map_err(|error| error.to_string()),
                Err(_) => Err("The save dialog closed".into()),
            }
        })
    }
}

/// The destination itself, whether file or PNG-sequence folder. Linux does
/// not yet write caption sidecars, so there is nothing else to reserve here.
fn existing_outputs(destination: &Path) -> Vec<PathBuf> {
    std::fs::symlink_metadata(destination)
        .ok()
        .map(|_| vec![destination.to_path_buf()])
        .unwrap_or_default()
}

fn shown_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

fn replace_question_copy(existing: &[PathBuf]) -> (String, String) {
    let names: Vec<String> = existing
        .iter()
        .map(|path| format!("“{}”", shown_name(path)))
        .collect();
    let (title, list) = match names.as_slice() {
        [one] => (format!("Replace {one}?"), format!("{one} already exists.")),
        [rest @ .., last] => (
            format!("Replace {} files?", names.len()),
            format!("{} and {last} already exist.", rest.join(", ")),
        ),
        [] => (String::new(), String::new()),
    };
    (
        title,
        format!("{list} The ones replaced are kept in the folder’s export archive."),
    )
}

fn run_frozen_export(
    frozen: &FrozenExport,
    fonts: pm_render::text::host::RenderFonts,
    cancel: &AtomicBool,
    progress: &mut (dyn FnMut(pm_export::render::Progress) + Send),
) -> Result<PathBuf, String> {
    if cancel.load(Ordering::Acquire) {
        return Err("cancelled".into());
    }
    let media = engine::Media::resolve(&frozen.publication.snapshot, frozen.media_table.clone())
        .map_err(|error| format!("{error:#}"))?;
    if frozen.options.format == Format::Json {
        return pm_builtins::delivery::portable(
            &frozen.publication.snapshot,
            &media.paths.paths,
            &frozen.destination,
            frozen.replace,
            cancel,
        );
    }
    let planned = pm_builtins::delivery::plan(
        &frozen.publication.snapshot,
        &frozen.options,
        frozen.playhead,
    )?;
    let settings = planned.settings.ok_or("Missing render settings")?;
    let overwrite = if frozen.replace {
        Overwrite::Replace
    } else {
        Overwrite::Fail
    };
    engine::render_delivery(
        frozen.publication.snapshot.clone(),
        &media.paths,
        frozen.destination.clone(),
        settings,
        fonts,
        overwrite,
        cancel,
        progress,
    )
    .map_err(|error| format!("{error:#}"))
}

impl Editor {
    fn active_export_is(&self, active: &ActiveExport) -> bool {
        self.panels
            .export
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(&current.cancel, &active.cancel))
    }

    pub(super) fn publish_render_queue(&self) {
        let Some(runtime) = self
            .panels
            .project
            .as_ref()
            .map(|mounted| mounted.runtime.clone())
        else {
            return;
        };
        let store = crate::render_queue::store(&self.profile);
        store.submit(move |queue| {
            publish_queue(queue, &runtime);
            Ok(())
        });
    }

    fn export_destination_directory(&self, published: &Published) -> PathBuf {
        published
            .path
            .as_deref()
            .map(absolute_path)
            .as_deref()
            .and_then(Path::parent)
            .or_else(|| {
                self.panels
                    .export_destinations
                    .values()
                    .next_back()
                    .and_then(|destination| destination.path.parent())
            })
            .map(Path::to_owned)
            .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
            .unwrap_or_else(|| self.profile.clone())
    }

    pub(super) fn choose_export_destination(
        &mut self,
        runtime: Arc<Builtins>,
        value: &Value,
        cx: &mut Context<Self>,
    ) {
        let Some(published) = self.published.clone().filter(|_| !self.busy) else {
            return;
        };
        let options = match pm_builtins::delivery::options(value) {
            Ok(options) => options,
            Err(message) => {
                let _ = runtime.observe_export(json!({"phase":"failed","message":message}));
                return;
            }
        };
        let extension = options.format.extension();
        let suggested = format!("{}.{extension}", project_name(&published));
        let directory = self.export_destination_directory(&published);
        let prompt = export_destination_prompt(&directory, &suggested, options.format == Format::Png, cx);
        self.busy = true;
        cx.notify();
        let document = published.snapshot.doc_id;
        let format = options.format;
        cx.spawn(async move |editor, cx| {
            let chosen = prompt.await;
            let path = chosen
                .as_ref()
                .ok()
                .and_then(|path| path.clone())
                .map(|path| fixed_destination(path, format));
            let selection = if let Some(path) = &path {
                json!({"path":path.to_string_lossy(),"format":format_key(format)})
            } else {
                Value::Null
            };
            let _ = runtime.observe_export_destination(selection);
            let _ = editor.update(cx, |editor, cx| {
                editor.busy = false;
                if let Some(path) = path
                    && editor
                        .published
                        .as_ref()
                        .is_some_and(|current| current.snapshot.doc_id == document)
                {
                    editor.panels.export_destinations.insert(
                        (document, format_key(format).into()),
                        ExportDestination { path },
                    );
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn begin_export(
        &mut self,
        runtime: Arc<Builtins>,
        value: Option<Value>,
        enqueue: bool,
        retry: bool,
        cx: &mut Context<Self>,
    ) {
        if self.busy || self.panels.export.is_some() {
            return;
        }
        let saved = retry.then(|| self.panels.export_retry.clone()).flatten();
        let (published, options, media_table, playhead, name) = if let Some(frozen) = &saved {
            (
                frozen.publication.clone(),
                frozen.options.clone(),
                frozen.media_table.clone(),
                frozen.playhead,
                frozen.name.clone(),
            )
        } else {
            let Some(published) = self.published.clone() else {
                return;
            };
            let Some(value) = value else {
                return;
            };
            let options = match pm_builtins::delivery::options(&value) {
                Ok(options) => options,
                Err(message) => {
                    let _ = runtime.observe_export(json!({"phase":"failed","message":message}));
                    return;
                }
            };
            let name = project_name(&published);
            (
                published.clone(),
                options,
                published.media.clone(),
                self.time,
                name,
            )
        };
        let format = options.format;
        let document = published.snapshot.doc_id;
        let chosen = if saved.is_none() {
            self.panels
                .export_destinations
                .get(&(document, format_key(format).into()))
                .map(|destination| destination.path.clone())
        } else {
            saved.as_ref().map(|frozen| frozen.destination.clone())
        };
        let needs_picker = chosen.is_none();
        let prompt = needs_picker.then(|| {
            let suggested = format!("{name}.{}", format.extension());
            let directory = self.export_destination_directory(&published);
            export_destination_prompt(&directory, &suggested, format == Format::Png, cx)
        });
        self.pause();
        self.busy = true;
        cx.notify();
        let profile = self.profile.clone();
        cx.spawn(async move |editor, cx| {
            let picked = match prompt {
                Some(prompt) => prompt.await,
                None => Ok(chosen),
            };
            let destination = picked
                .as_ref()
                .ok()
                .and_then(|path| path.clone())
                .map(|path| fixed_destination(path, format));
            if let Some(path) = &destination {
                let selection = json!({"path":path.to_string_lossy(),"format":format_key(format)});
                let _ = runtime.observe_export_destination(selection);
            }
            let Some(destination) = destination else {
                if let Err(message) = picked {
                    let _ = runtime.observe_export(json!({"phase":"failed","message":message}));
                } else {
                    let _ = runtime.observe_export(json!({"phase":"idle"}));
                }
                let _ = editor.update(cx, |editor, cx| {
                    editor.busy = false;
                    cx.notify();
                });
                return;
            };
            let existing = existing_outputs(&destination);
            let replace = if existing.is_empty() {
                false
            } else {
                let question = editor.update(cx, |editor, cx| editor.replace_prompt(&existing, cx));
                let answer = match question.ok().flatten() {
                    Some(answer) => answer.await,
                    None => None,
                };
                answer == Some(1)
            };
            if !existing.is_empty() && !replace {
                let _ = runtime.observe_export(json!({"phase":"idle"}));
                let _ = editor.update(cx, |editor, cx| {
                    editor.busy = false;
                    cx.notify();
                });
                return;
            }
            let frozen = if let Some(mut frozen) = saved {
                frozen.destination = destination;
                frozen.replace = replace;
                frozen
            } else {
                FrozenExport {
                    publication: published,
                    queue: None,
                    options,
                    media_table,
                    playhead,
                    destination,
                    replace,
                    name,
                }
            };
            if enqueue {
                let store = crate::render_queue::store(&profile);
                let queue_runtime = runtime.clone();
                let added = store
                    .run(move |queue| {
                        let result = frozen.record().and_then(|input| queue.add(input));
                        publish_queue(queue, &queue_runtime);
                        result
                    })
                    .await;
                let _ = runtime.observe_export(json!({"phase":"idle"}));
                let _ = editor.update(cx, |editor, cx| {
                    editor.busy = false;
                    if let Err(error) = added {
                        editor.message(error, cx);
                    }
                    cx.notify();
                });
                return;
            }
            let _ = editor.update(cx, |editor, cx| {
                editor.busy = false;
                if let Some(path) = editor.panels.export_destinations.get_mut(&(
                    frozen.publication.snapshot.doc_id,
                    format_key(frozen.options.format).into(),
                )) {
                    path.path = frozen.destination.clone();
                } else {
                    editor.panels.export_destinations.insert(
                        (
                            frozen.publication.snapshot.doc_id,
                            format_key(frozen.options.format).into(),
                        ),
                        ExportDestination {
                            path: frozen.destination.clone(),
                        },
                    );
                }
                let mut retry_export = frozen.clone();
                retry_export.queue = None;
                editor.panels.export_retry = Some(retry_export);
                editor.start_frozen_export(runtime.clone(), frozen, cx, ActiveExport::new());
                cx.notify();
            });
        })
        .detach();
    }

    fn replace_prompt(
        &mut self,
        existing: &[PathBuf],
        cx: &mut Context<Self>,
    ) -> Option<Pin<Box<dyn Future<Output = Option<usize>> + Send>>> {
        let handle = self
            .panels
            .windows
            .get("export")
            .copied()
            .or_else(|| cx.windows().into_iter().next())?;
        let (title, detail) = replace_question_copy(existing);
        handle
            .update(cx, |_, window, cx| {
                window.prompt(
                    PromptLevel::Warning,
                    &title,
                    Some(&detail),
                    &[
                        PromptButton::cancel("Cancel"),
                        PromptButton::ok("Replace"),
                    ],
                    cx,
                )
            })
            .ok()
            .map(|receiver| {
                Box::pin(async move { receiver.await.ok() })
                    as Pin<Box<dyn Future<Output = Option<usize>> + Send>>
            })
    }

    fn start_frozen_export(
        &mut self,
        runtime: Arc<Builtins>,
        frozen: FrozenExport,
        cx: &mut Context<Self>,
        active: ActiveExport,
    ) {
        if self.panels.export.is_some() && !self.active_export_is(&active) {
            return;
        }
        if let Some(id) = frozen.queue {
            let _ = active.queue.set(id);
        }
        self.panels.export = Some(active.clone());
        cx.notify();
        let fonts = self.fonts.sibling();
        let profile = self.profile.clone();
        cx.spawn(async move |editor, cx| {
            let store = crate::render_queue::store(&profile);
            let mut queue_id = frozen.queue;
            if queue_id.is_none() {
                let queue_runtime = runtime.clone();
                let input = frozen.record();
                let added = match input {
                    Ok(input) => {
                        store
                            .run(move |queue| {
                                let result = queue.add_rendering(input);
                                publish_queue(queue, &queue_runtime);
                                result
                            })
                            .await
                    }
                    Err(error) => Err(error),
                };
                if let Ok(id) = added {
                    let _ = active.queue.set(id);
                    queue_id = Some(id);
                }
            }
            if let Some(id) = queue_id
                && let Ok(true) = store
                    .run(move |queue| Ok(queue.cancelled(id)))
                    .await
            {
                active.cancel.store(true, Ordering::Release);
            }
            let _ = runtime.observe_export(json!({"phase":"preparing"}));
            let updates = runtime.clone();
            let queue_updates = store.clone();
            let cancel = active.cancel.clone();
            let progress_id = queue_id;
            let render_frozen = frozen.clone();
            let work = cx.background_executor().spawn(async move {
                let started = Instant::now();
                let mut updated = None::<Instant>;
                run_frozen_export(&render_frozen, fonts, &cancel, &mut |progress| {
                    let now = Instant::now();
                    if updated.is_some_and(|last| now - last < Duration::from_millis(150)) {
                        return;
                    }
                    updated = Some(now);
                    let elapsed = started.elapsed().as_secs_f64();
                    let mut run = if let Some(checked) = progress.checked {
                        json!({"phase":"checking","frame":checked,"total":progress.frames,"elapsed":elapsed})
                    } else {
                        let frame = progress.frames_done;
                        let eta = (frame > 0 && frame < progress.frames).then(|| {
                            elapsed * (progress.frames - frame) as f64 / frame as f64
                        });
                        let mut run = json!({"phase":"rendering","frame":frame,"total":progress.frames,"elapsed":elapsed});
                        if let Some(eta) = eta {
                            run["eta"] = json!(eta);
                        }
                        run
                    };
                    let _ = updates.observe_export(run);
                    if let Some(id) = progress_id {
                        let queue_runtime = updates.clone();
                        let fraction = progress.fraction();
                        queue_updates.submit(move |queue| {
                            queue.progress(id, fraction);
                            publish_queue(queue, &queue_runtime);
                            Ok(())
                        });
                    }
                })
            });
            let result = work.await;
            let cancelled = active.cancel.load(Ordering::Acquire);
            let outcome = match &result {
                Ok(path) => json!({"phase":"done","path":path}),
                Err(_) if cancelled => json!({"phase":"cancelled"}),
                Err(error) => json!({"phase":"failed","message":error}),
            };
            if let Some(id) = queue_id {
                let queue_runtime = runtime.clone();
                let status = if cancelled {
                    "Cancelled"
                } else if result.is_ok() {
                    "Done"
                } else {
                    "Failed"
                };
                let error = result.as_ref().err().cloned().unwrap_or_default();
                let _ = store
                    .run(move |queue| {
                        let result = queue.finish(id, status, error);
                        publish_queue(queue, &queue_runtime);
                        result
                    })
                    .await;
            }
            let _ = runtime.observe_export(outcome);
            let queued = frozen.queue.is_some();
            let _ = editor.update(cx, |editor, cx| {
                if editor.active_export_is(&active) {
                    editor.panels.export = None;
                    if result.is_ok() || cancelled {
                        editor.panels.export_retry = None;
                    }
                }
                editor.busy = false;
                cx.notify();
                if queued {
                    editor.render_pending_exports(runtime.clone(), cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn render_pending_exports(&mut self, runtime: Arc<Builtins>, cx: &mut Context<Self>) {
        if self.busy || self.panels.export.is_some() {
            return;
        }
        let (Some(template),) = (self.published.clone(),) else {
            return;
        };
        let reservation = ActiveExport::new();
        self.panels.export = Some(reservation.clone());
        cx.notify();
        let store = crate::render_queue::store(&self.profile);
        cx.spawn(async move |editor, cx| {
            let queue_runtime = runtime.clone();
            let taken = store
                .run(move |queue| {
                    let result = (|| {
                        let Some((id, record)) = queue.take_pending()? else {
                            return Ok(None);
                        };
                        match FrozenExport::restore(&record, &template, id) {
                            Ok(frozen) => Ok(Some((id, frozen))),
                            Err(error) => {
                                queue.finish(id, "Failed", error.clone())?;
                                Err(error)
                            }
                        }
                    })();
                    publish_queue(queue, &queue_runtime);
                    result
                })
                .await;
            let _ = editor.update(cx, |editor, cx| {
                if !editor.active_export_is(&reservation) {
                    return;
                }
                match taken {
                    Ok(Some((id, frozen))) if !reservation.cancel.load(Ordering::Acquire) => {
                        let _ = reservation.queue.set(id);
                        editor.start_frozen_export(runtime.clone(), frozen, cx, reservation);
                    }
                    Ok(Some((id, _))) => {
                        editor.panels.export = None;
                        let queue_runtime = runtime.clone();
                        cx.spawn(async move |_, _| {
                            let _ = store
                                .run(move |queue| {
                                    let result = queue.finish(id, "Cancelled", String::new());
                                    publish_queue(queue, &queue_runtime);
                                    result
                                })
                                .await;
                        })
                        .detach();
                    }
                    Ok(None) => {
                        editor.panels.export = None;
                    }
                    Err(error) => {
                        editor.panels.export = None;
                        editor.message(error, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn export_queue_action(
        &mut self,
        runtime: Arc<Builtins>,
        request: u64,
        input: Value,
        cx: &mut Context<Self>,
    ) {
        let id = input["id"].as_u64().unwrap_or(0);
        let action = input["action"].as_str().unwrap_or("").to_owned();
        if action == "cancel"
            && let Some(active) = &self.panels.export
        {
            // Only one export can render at a time. Cancel it even if its
            // queue id has not been published to this handle yet.
            active.cancel.store(true, Ordering::Release);
        }
        let retry = action == "retry";
        let store = crate::render_queue::store(&self.profile);
        let queue_runtime = runtime.clone();
        let reply = store.submit(move |queue| {
            let result = queue.action(id, &action);
            publish_queue(queue, &queue_runtime);
            result
        });
        cx.spawn(async move |editor, cx| {
            let result = reply
                .recv()
                .await
                .unwrap_or_else(|_| Err("Render queue worker stopped".into()));
            if retry && result.is_ok() {
                let _ = editor.update(cx, |editor, cx| {
                    editor.render_pending_exports(runtime.clone(), cx)
                });
            }
            runtime.platform_reply(request, result.map(|_| Value::Null));
        })
        .detach();
    }

    pub(super) fn reveal_queue_export(&mut self, input: Value, cx: &mut Context<Self>) {
        let id = input["id"].as_u64().unwrap_or(0);
        let store = crate::render_queue::store(&self.profile);
        cx.spawn(async move |editor, cx| {
            if let Ok(Some(path)) = store
                .run(move |queue| Ok(queue.completed_path(id)))
                .await
            {
                let _ = editor.update(cx, |_, cx| cx.reveal_path(&path));
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_kernel::project_io::{FileVersion, MediaEntry, MediaSource, MediaTable};
    use std::io::Write;

    #[test]
    fn overwrite_question_names_every_existing_output() {
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("Film.mp4");
        let captions = dir.path().join("Film.srt");
        std::fs::write(&video, b"video").unwrap();
        std::fs::write(&captions, b"captions").unwrap();
        let existing = [video.clone(), captions.clone()];
        let (title, detail) = replace_question_copy(&existing);
        assert_eq!(title, "Replace 2 files?");
        assert!(detail.contains("“Film.mp4”"));
        assert!(detail.contains("“Film.srt”"));
        assert!(detail.contains("export archive"));
    }

    #[test]
    fn existing_output_detection_covers_files_and_sequence_folders() {
        let dir = tempfile::tempdir().unwrap();
        assert!(existing_outputs(&dir.path().join("new.mp4")).is_empty());
        let file = dir.path().join("Film.mp4");
        std::fs::write(&file, b"video").unwrap();
        assert_eq!(existing_outputs(&file), vec![file]);
        let sequence = dir.path().join("Frames.png");
        std::fs::create_dir(&sequence).unwrap();
        assert_eq!(existing_outputs(&sequence), vec![sequence]);
    }

    #[test]
    fn an_uncommitted_output_removes_its_partial_file() {
        let dir = tempfile::tempdir().unwrap();
        let destination = dir.path().join("clip.mp4");
        let temporary;
        {
            let output = AtomicOutput::new(&destination, Overwrite::Fail, None).unwrap();
            temporary = output.temp_path().to_path_buf();
            std::fs::write(&temporary, b"partial").unwrap();
            assert!(temporary.exists());
        }
        assert!(!temporary.exists());
        assert!(!destination.exists());
    }

    #[test]
    fn portable_project_export_writes_a_pmv() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../acceptance/data/fixtures/portable-media.pmv");
        let opened = pm_kernel::open_project(&fixture, Default::default()).unwrap();
        let store = pm_kernel::DocumentStore::open(opened);
        let snapshot = store.snapshot();
        let media = engine::Media::resolve(&snapshot, store.media().clone()).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let destination = dir.path().join("portable.pmv");
        let written = pm_builtins::delivery::portable(
            &snapshot,
            &media.paths.paths,
            &destination,
            false,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(written, destination);
        let bytes = std::fs::read(destination).unwrap();
        assert_eq!(&bytes[..5], b"PMV4\n");
        assert!(bytes.len() > 5);
    }

    #[test]
    fn queued_memory_media_round_trips() {
        let mut table = MediaTable::default();
        table.insert(MediaEntry {
            id: "asset".into(),
            media_type: "image/png".into(),
            revision: "revision".into(),
            source: MediaSource::Memory(Arc::from(&b"png bytes"[..])),
        });
        let record = media_entries_record(&table).unwrap();
        let restored = restore_media_entries(&record).unwrap();
        let entry = restored.get("asset").unwrap();
        assert_eq!(entry.length(), 9);
        let dir = tempfile::tempdir().unwrap();
        let copy = dir.path().join("copy");
        entry.copy_to(&copy).unwrap();
        assert_eq!(std::fs::read(copy).unwrap(), b"png bytes");
    }

    #[test]
    fn fixed_destination_makes_relative_paths_absolute_and_extends_names() {
        let path = fixed_destination(Path::new("clip").to_path_buf(), Format::Mp4);
        assert!(path.is_absolute());
        assert_eq!(path.extension().and_then(|ext| ext.to_str()), Some("mp4"));
        let path = fixed_destination(Path::new("clip.MP4").to_path_buf(), Format::Mp4);
        assert_eq!(path.file_name().and_then(|name| name.to_str()), Some("clip.MP4"));
    }

    #[test]
    fn queued_embedded_media_round_trips_while_the_project_is_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project.pmv");
        let mut file = std::fs::File::create(&project).unwrap();
        file.write_all(b"0123456789media bytes").unwrap();
        file.sync_all().unwrap();
        drop(file);
        let version = FileVersion::read(&project).unwrap().unwrap();
        let mut table = MediaTable::default();
        table.insert(MediaEntry {
            id: "asset".into(),
            media_type: "video/mp4".into(),
            revision: "revision".into(),
            source: MediaSource::Embedded {
                file: Arc::new(version),
                offset: 10,
                length: 11,
                sha256: None,
            },
        });
        let record = media_entries_record(&table).unwrap();
        let restored = restore_media_entries(&record).unwrap();
        let copy = dir.path().join("copy");
        restored.get("asset").unwrap().copy_to(&copy).unwrap();
        assert_eq!(std::fs::read(copy).unwrap(), b"media bytes");
    }
}
