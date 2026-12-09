//! Linux captions panel and SRT/WebVTT routes. Document reading, parsing,
//! serialization and command construction are shared with the macOS panel;
//! this module owns GPUI interaction state, pickers, drops and the Linux
//! Export Captions sheet.

use super::Editor;
use crate::captions_panel::{
    CAPTION_EXTENSIONS, Doc, add_span, cues_command, decode_text, edit, file_info, import_command,
    is_caption_file, model, read, sidecar_text, slug, timecode, write_file,
};
use crate::document_paths;
use crate::platform::{PickError, PickKind, PlatformIo};
use crate::seams::file_drop::{FileDrops, system_file_drops};
use crate::seams::sheet::surface_blueprint;
use crate::seams::sheet::{
    SheetBlueprint, SheetButtonSpec, SheetChoiceRow, SheetChoiceStyle, SheetEvent, SheetHost,
    SheetId, SheetPopupRow, SheetRowSpec,
};
use crate::seams::window::WindowRef;
use crate::surfaces::dialog_model::{DialogId, Field, NativePiece, Surface, WindowId};
use gpui::{prelude::*, *};
use pm_captions::CaptionFormat;
use pm_design::Tokens;
use pm_kernel::commands::captions::CaptionEdit;
use pm_kernel::{Call, Caller, Reply, SelectionCall, WriteBody};
use pm_services::surfaces::captions::{self as backing, Layer, SelectionMode};
use pm_shell::text_input::{TextEvent, TextInputKind, TextInputView};
use serde_json::json;
use std::path::{Path, PathBuf};

const ROW_HEIGHT: f32 = 44.0;
const PANEL_PADDING: f32 = 8.0;

pub(crate) fn caption_paths(paths: &[PathBuf]) -> Vec<PathBuf> {
    paths
        .iter()
        .filter(|path| is_caption_file(path))
        .cloned()
        .collect()
}

pub(crate) fn export_path_error(path: &Path, format: CaptionFormat) -> Option<String> {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let expected = match format {
        CaptionFormat::Srt => "srt",
        CaptionFormat::Vtt => "vtt",
    };
    (extension != expected).then(|| {
        format!(
            "Choose a .{expected} file for {} captions.",
            match format {
                CaptionFormat::Srt => "SRT",
                CaptionFormat::Vtt => "WebVTT",
            }
        )
    })
}

fn parse_seconds(value: &str) -> Option<f64> {
    let value: f64 = value.trim().parse().ok()?;
    value.is_finite().then_some(value)
}

fn single_picked_path(
    result: Result<Option<Vec<PathBuf>>, PickError>,
) -> Result<Option<PathBuf>, PickError> {
    result.map(|paths| paths.and_then(|mut paths| (!paths.is_empty()).then(|| paths.remove(0))))
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

struct SearchField {
    view: Entity<TextInputView>,
    _events: Subscription,
}

struct EditingCaption {
    layer: String,
    cue: String,
    original: String,
    focused: bool,
    view: Entity<TextInputView>,
    _events: Subscription,
}

struct TimingEditor {
    layer: String,
    cue: String,
    start: Entity<TextInputView>,
    end: Entity<TextInputView>,
    _start_events: Subscription,
    _end_events: Subscription,
}

#[derive(Default)]
pub(crate) struct CaptionsState {
    cache: Option<(u64, u64, Doc)>,
    chosen: Option<String>,
    pub(crate) selection: backing::Selection,
    query: String,
    search: Option<SearchField>,
    editing: Option<EditingCaption>,
    timing: Option<TimingEditor>,
    panel_focus: Option<FocusHandle>,
    pending_edit: Option<(String, String)>,
    export_sheet: Option<SheetId>,
    speech_sheet: Option<SheetId>,
    generating: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
}

impl CaptionsState {
    fn reset_transient(&mut self) {
        self.editing = None;
        self.timing = None;
        self.pending_edit = None;
        self.export_sheet = None;
        self.speech_sheet = None;
    }
}

impl Editor {
    pub(crate) fn captions_doc(&mut self) -> Option<Doc> {
        let published = self.published.clone()?;
        let stamp = (published.snapshot.doc_id, published.revision());
        if self
            .captions
            .cache
            .as_ref()
            .is_none_or(|cache| (cache.0, cache.1) != stamp)
        {
            let doc = read(&published)?;
            self.captions.selection.prune(&doc.layers);
            self.captions.cache = Some((stamp.0, stamp.1, doc));
        }
        self.captions.cache.as_ref().map(|cache| cache.2.clone())
    }

    fn captions_stamp(&self) -> Option<pm_services::surfaces::DocumentStamp> {
        let published = self.published.as_ref()?;
        Some(pm_services::surfaces::DocumentStamp {
            project: published.project.clone(),
            session: published.snapshot.doc_id,
            revision: published.revision(),
        })
    }

    fn captions_selected_layers(&self) -> Vec<String> {
        self.published
            .as_ref()
            .map(|published| published.selection.layers().to_vec())
            .unwrap_or_default()
    }

    pub(crate) fn captions_layer(&mut self) -> Option<Layer> {
        let doc = self.captions_doc()?;
        let selected = self.captions_selected_layers();
        backing::choose_layer(&doc.layers, &selected, self.captions.chosen.as_deref()).cloned()
    }

    fn captions_search_field(&mut self, cx: &mut Context<Self>) -> Entity<TextInputView> {
        if self.captions.search.is_none() {
            let query = self.captions.query.clone();
            let tokens = pm_shell::scale().clone();
            let view = cx.new(|cx| {
                TextInputView::with_kind(
                    TextInputKind::DenseText,
                    "Search captions",
                    query,
                    tokens,
                    cx,
                )
            });
            let events = cx.subscribe(&view, |editor, _, event: &TextEvent, cx| {
                if let TextEvent::Changed(text) = event {
                    editor.captions.query = text.clone();
                    cx.notify();
                }
            });
            self.captions.search = Some(SearchField {
                view,
                _events: events,
            });
        }
        self.captions
            .search
            .as_ref()
            .expect("search field just created")
            .view
            .clone()
    }

    /// One captions edit as one Undo transaction. `then` runs only after the
    /// kernel accepted the transaction, mirroring the macOS panel contract.
    fn captions_apply(
        &mut self,
        label: &str,
        commands: Vec<pm_kernel::Command>,
        then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = &self.session else { return };
        let revision = self
            .published
            .as_ref()
            .map(|published| published.revision());
        let call = Call::Transact {
            label: Some(label.into()),
            expected_revision: revision,
            body: WriteBody::Commands(commands),
        };
        let pending = self.kernel.call(
            &session.project,
            pm_kernel::Request::new(Caller::native(), call),
        );
        let failure_label = format!("Couldn’t {}", label.to_lowercase());
        cx.spawn(async move |this, cx| {
            let result = pending.await;
            let _ = this.update(cx, |editor, cx| {
                match result {
                    Some(Ok(ack)) if !matches!(ack.reply, Reply::Throw(_)) => then(editor, cx),
                    Some(Ok(ack)) => {
                        if let Reply::Throw(error) = ack.reply {
                            editor.failure("Captions", error.to_string(), cx);
                        }
                    }
                    _ => editor.failure("Captions", failure_label, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn captions_select_only(&mut self, layer: &str, cx: &mut Context<Self>) {
        if self.captions_selected_layers() == [layer.to_owned()] {
            return;
        }
        if let Some(published) = &self.published {
            let call = SelectionCall::Layers {
                ids: vec![layer.into()],
                add: false,
            };
            let request = pm_kernel::Request::new(Caller::native(), call.user())
                .with_document(published.snapshot.doc_id);
            self.submit(request, None, cx);
        }
    }

    pub(crate) fn captions_select(
        &mut self,
        layer: Layer,
        cue: &str,
        mode: SelectionMode,
        cx: &mut Context<Self>,
    ) {
        if let Some(time) = self.captions.selection.select(&layer, cue, mode) {
            self.captions.chosen = Some(layer.id.clone());
            self.captions_select_only(&layer.id, cx);
            self.seek(time, cx);
        }
        cx.notify();
    }

    fn captions_layer_cloned(&mut self, layer_id: &str) -> Option<Layer> {
        self.captions_doc()?
            .layers
            .iter()
            .find(|layer| layer.id == layer_id)
            .cloned()
    }

    fn captions_select_by_id(
        &mut self,
        layer_id: &str,
        cue: &str,
        mode: SelectionMode,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(layer) = self.captions_layer_cloned(layer_id) else {
            return false;
        };
        self.captions_select(layer, cue, mode, cx);
        true
    }

    fn begin_caption_edit_by_id(&mut self, layer_id: &str, cue: &str, cx: &mut Context<Self>) {
        if let Some(layer) = self.captions_layer_cloned(layer_id) {
            self.begin_caption_edit(&layer, cue, cx);
        }
    }

    pub(crate) fn captions_command(&mut self, name: &str, cx: &mut Context<Self>) -> bool {
        match name {
            "addCaption" => self.add_caption(cx),
            "importCaptions" => self.pick_captions_import(cx),
            "exportCaptions" => self.show_captions_export_sheet(self.window_ref(), cx),
            "generateCaptions" => self.generate_captions(None, cx),
            "deleteCaptions" => return self.delete_captions(cx),
            "splitCaption" => return self.split_caption_at_playhead(cx),
            other if other.starts_with("captions.layer:") => {
                let id = &other["captions.layer:".len()..];
                self.captions.chosen = Some(id.into());
                self.captions_select_only(id, cx);
                cx.notify();
            }
            other if other.starts_with("captions.cue:") => {
                // Timeline cue command: captions.cue:<verb>:<layer>\u{1f}<cue>.
                let rest = &other["captions.cue:".len()..];
                let Some((verb, ids)) = rest.split_once(':') else {
                    return false;
                };
                let Some((layer_id, cue)) = ids.split_once('\u{1f}') else {
                    return false;
                };
                let Some(layer) = self.captions_doc().and_then(|doc| {
                    doc.layers
                        .iter()
                        .find(|layer| layer.id == layer_id)
                        .cloned()
                }) else {
                    return false;
                };
                let mode = match verb {
                    "extend" => SelectionMode::Extend,
                    "toggle" => SelectionMode::Toggle,
                    _ => SelectionMode::Replace,
                };
                self.captions_select(layer.clone(), cue, mode, cx);
                if verb == "edit" {
                    self.begin_caption_edit(&layer, cue, cx);
                }
            }
            _ => return false,
        }
        true
    }

    /// The model download/choice sheet used when generation needs a model,
    /// mirroring macOS `model_sheet`: the offered word-timing models,
    /// recommended first; Download keeps the sheet with its progress and the
    /// generation continues once the model is ready. Cancelling the sheet
    /// leaves the download running in Settings › Transcription.
    fn speech_model_sheet(&mut self, reason: &str, ids: Vec<String>, cx: &mut Context<Self>) {
        use pm_services::surfaces::transcription::Status;
        if self.captions.speech_sheet.is_some() {
            return;
        }
        let Some(store) = pm_builtins::speech::store().cloned() else {
            self.message("Transcription isn’t available here.", cx);
            return;
        };
        let status: Status = match serde_json::from_value(store.status()) {
            Ok(status) => status,
            Err(_) => {
                self.message("Couldn’t read the transcription models.", cx);
                return;
            }
        };
        let mut offered: Vec<_> = status.offered(true).into_iter().cloned().collect();
        offered.sort_by_key(|model| !model.recommended);
        if offered.is_empty() {
            self.message(reason, cx);
            return;
        }
        let raw = store.status();
        let facts = |id: &str| {
            raw["models"]
                .as_array()
                .and_then(|models| models.iter().find(|model| model["id"] == id))
                .map(|model| {
                    let name = model["name"].as_str().unwrap_or(id);
                    let tag = if model["recommended"] == true {
                        " · Recommended"
                    } else {
                        ""
                    };
                    format!("{name}{tag} — {}", pm_builtins::speech::facts(model))
                })
                .unwrap_or_else(|| id.to_owned())
        };
        let mut field = Field::new(
            "model",
            "Speech Model",
            NativePiece::PopUpButton,
            offered.iter().map(|model| facts(&model.id)).collect(),
        );
        field.description = Some("Runs on this computer. Your audio is never uploaded.".into());
        let owner = self.window_ref();
        let mut surface = Surface::sheet(
            DialogId("captions-speech-model".into()),
            WindowId(owner.key().to_string()),
            "Download a Speech Model",
            vec![field],
            "Download",
        );
        surface.line = Some(reason.into());
        surface.first_selected = Some("model".into());
        let blueprint = surface_blueprint(&surface);
        let opened = match self
            .sheet_host
            .open_blueprint(&owner, blueprint, Some("model"))
        {
            Ok(opened) => opened,
            Err(error) => {
                self.message(format!("Couldn’t open the speech-model sheet: {error}"), cx);
                return;
            }
        };
        let sheet = opened.id;
        self.captions.speech_sheet = Some(sheet);
        self.sheet_host.notify(cx);
        let events = opened.events;
        cx.spawn(async move |this, cx| {
            let mut chosen: Option<String> = None;
            loop {
                let mut batch = Vec::new();
                while let Ok(event) = events.try_recv() {
                    batch.push(event);
                }
                if events.is_closed() {
                    let _ = this.update(cx, |editor, cx| {
                        if editor.captions.speech_sheet == Some(sheet) {
                            editor.captions.speech_sheet = None;
                            editor.sheet_host.notify(cx);
                        }
                    });
                    return;
                }
                enum Step {
                    Keep,
                    Close,
                    Generate(Vec<String>),
                }
                let step = this
                    .update(cx, |editor, cx| {
                        if editor.captions.speech_sheet != Some(sheet) {
                            return Step::Close;
                        }
                        for event in batch {
                            match event {
                                SheetEvent::Action(action) if action == "cancel" => {
                                    // The download keeps going; Settings › Transcription shows it.
                                    return Step::Close;
                                }
                                SheetEvent::Cancelled => return Step::Close,
                                SheetEvent::Action(action) if action == "apply" => {
                                    if chosen.is_none() {
                                        let index =
                                            editor.sheet_host.popup(sheet, "model").unwrap_or(0);
                                        if let Some(model) = offered.get(index) {
                                            let id = model.id.clone();
                                            if let Err(error) = store.download(&id) {
                                                editor.sheet_host.describe(
                                                    sheet,
                                                    "model",
                                                    &error,
                                                    pm_shell::scale().colors.danger,
                                                );
                                            } else {
                                                editor.sheet_host.enable(sheet, "apply", false);
                                                chosen = Some(id);
                                            }
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                        // A download in progress: show it, and go on once it lands.
                        if let Some(id) = &chosen {
                            let status = store.status();
                            let model = status["models"]
                                .as_array()
                                .and_then(|models| {
                                    models.iter().find(|model| model["id"] == id.as_str())
                                })
                                .cloned()
                                .unwrap_or_default();
                            match model["state"].as_str() {
                                Some("ready") => {
                                    return Step::Generate(ids.clone());
                                }
                                Some("error") => {
                                    editor.sheet_host.describe(
                                        sheet,
                                        "model",
                                        model["error"]
                                            .as_str()
                                            .unwrap_or("The download failed. Try again."),
                                        pm_shell::scale().colors.danger,
                                    );
                                    editor.sheet_host.enable(sheet, "apply", true);
                                    chosen = None;
                                }
                                _ => {
                                    let done = model["downloadedBytes"].as_u64().unwrap_or(0);
                                    let size = model["size"].as_u64().unwrap_or(0);
                                    editor.sheet_host.describe(
                                        sheet,
                                        "model",
                                        &format!(
                                            "Downloading {} — {} of {}",
                                            model["name"].as_str().unwrap_or(""),
                                            pm_transcribe::store::format_bytes(done),
                                            pm_transcribe::store::format_bytes(size)
                                        ),
                                        pm_shell::scale().colors.secondary,
                                    );
                                }
                            }
                        }
                        editor.sheet_host.notify(cx);
                        Step::Keep
                    })
                    .unwrap_or(Step::Close);
                match step {
                    Step::Keep => {}
                    Step::Close => {
                        let _ = this.update(cx, |editor, cx| {
                            editor.sheet_host.close(sheet);
                            editor.captions.speech_sheet = None;
                            editor.sheet_host.notify(cx);
                        });
                        return;
                    }
                    Step::Generate(ids) => {
                        let _ = this.update(cx, |editor, cx| {
                            editor.sheet_host.close(sheet);
                            editor.captions.speech_sheet = None;
                            editor.sheet_host.notify(cx);
                            editor.generate_captions(Some(ids), cx);
                        });
                        return;
                    }
                }
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(200))
                    .await;
            }
        })
        .detach();
    }

    /// Generate Captions on `ids` (the selection when `None`), mirroring the
    /// macOS flow: SheetHost for the missing-model choice, a Background Tasks
    /// row with progress and cancel, a notification on completion, and the
    /// shared kernel caption-layer write. Linux adds the explicit runtime
    /// capability check before any download is offered.
    pub(crate) fn generate_captions(&mut self, ids: Option<Vec<String>>, cx: &mut Context<Self>) {
        let Some(published) = self.published.clone() else {
            return;
        };
        let ids = ids.unwrap_or_else(|| self.timeline.selection.layers().to_vec());
        let Some((_comp_id, comp)) = crate::captions_generate::open_comp(&published) else {
            return;
        };
        let targets = crate::captions_generate::targets(&comp, &ids);
        if targets.is_empty() {
            self.message("Select an audio or video clip to caption.", cx);
            return;
        }
        if self.captions.generating.is_some() {
            self.message("Captions are already being generated.", cx);
            return;
        }
        if !crate::transcription::runtime_available() {
            self.message(
                "Captions can’t be generated: the transcription runtime is missing.",
                cx,
            );
            return;
        }
        if !crate::transcription::model_available(true) {
            let Some(store) = crate::transcription::store() else {
                self.message("Transcription isn’t available here.", cx);
                return;
            };
            let reason = if store.active().is_some() {
                "Captions need a speech model that times each word."
            } else {
                "Captions need a speech model."
            };
            self.speech_model_sheet(reason, ids, cx);
            return;
        }
        let document = published.snapshot.doc_id;
        // Captions belong to the composition the clips were read from, even
        // when the person opens another composition while transcription runs.
        let comp_id = published
            .snapshot
            .open_comp()
            .unwrap_or_else(|| published.snapshot.render_comp());
        let total = targets
            .iter()
            .map(|target| target.dur)
            .sum::<f64>()
            .ceil()
            .max(1.) as u64;
        let title = if targets.len() == 1 {
            targets[0].name.clone()
        } else {
            format!("{} clips", targets.len())
        };
        let project = published.project.clone();
        let task = match super::caption_tasks::CaptionTask::begin(title, &project, total) {
            Ok(task) => task,
            Err(error) => {
                self.message(format!("Captions couldn’t start: {error}"), cx);
                return;
            }
        };
        let cancel = task.cancel.clone();
        self.captions.generating = Some(cancel.clone());
        let progress_task = task.clone();
        let progress = std::sync::Arc::new(move |fraction: f64| {
            progress_task.progress((fraction * total as f64) as u64, total);
        }) as std::sync::Arc<dyn Fn(f64) + Send + Sync>;
        let profile = self.profile.clone();
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    crate::captions_generate::generate(
                        &published, &targets, &profile, &cancel, progress,
                    )
                })
                .await;
            let settle_task = task.clone();
            let landed = this
                .update(cx, |editor, cx| {
                    editor.captions.generating = None;
                    if editor.published.as_ref().map(|p| p.snapshot.doc_id) != Some(document) {
                        task.finish(Err("The project changed before captions were ready.".into()));
                        editor.message("The project changed before captions were ready.", cx);
                        cx.notify();
                        return;
                    }
                    match outcome {
                        Ok(crate::captions_generate::Outcome::Captions {
                            cues,
                            count,
                            language,
                            name,
                        }) => {
                            let (layer_id, command) = crate::captions_panel::cues_command(
                                &name,
                                cues,
                                language,
                                Some(comp_id.clone()),
                            );
                            let revision = editor.published.as_ref().map(|p| p.revision());
                            let noun = if count == 1 { "caption" } else { "captions" };
                            let added = format!("Added {count} {noun}");
                            let Some(session) = &editor.session else {
                                task.finish(Err(
                                    "The project closed before captions were ready.".into()
                                ));
                                editor
                                    .message("The project closed before captions were ready.", cx);
                                cx.notify();
                                return;
                            };
                            let call = Call::Transact {
                                label: Some("Generate Captions".into()),
                                expected_revision: revision,
                                body: WriteBody::Commands(vec![command]),
                            };
                            let pending = editor.kernel.call(
                                &session.project,
                                pm_kernel::Request::new(Caller::native(), call),
                            );
                            let write_task = task.clone();
                            cx.spawn(async move |this, cx| {
                                let result = pending.await;
                                let settle_write = write_task.clone();
                                let landed = this
                                    .update(cx, |editor, cx| {
                                        match result {
                                            Some(Ok(ack))
                                                if !matches!(ack.reply, Reply::Throw(_)) =>
                                            {
                                                editor.captions.chosen = Some(layer_id.clone());
                                                editor.captions_select_only(&layer_id, cx);
                                                editor.message(added.clone(), cx);
                                                write_task.finish(Ok(()));
                                                crate::notifications::captions_finished(
                                                    true, &added, cx,
                                                );
                                            }
                                            Some(Ok(ack)) => {
                                                let error = match ack.reply {
                                                    Reply::Throw(error) => error.to_string(),
                                                    _ => unreachable!(),
                                                };
                                                write_task.finish(Err(error.clone()));
                                                editor.failure("Captions", error.clone(), cx);
                                                crate::notifications::captions_finished(
                                                    false, &error, cx,
                                                );
                                            }
                                            _ => {
                                                let error =
                                                    "Couldn't generate captions".to_string();
                                                write_task.finish(Err(error.clone()));
                                                editor.failure("Captions", error.clone(), cx);
                                                crate::notifications::captions_finished(
                                                    false, &error, cx,
                                                );
                                            }
                                        }
                                        cx.notify();
                                    })
                                    .is_ok();
                                if !landed {
                                    // The editor window closed with the write in
                                    // flight: settle the row so it never runs forever.
                                    let _ = settle_write.finish(Err(
                                        "The editor closed before captions were written.".into(),
                                    ));
                                }
                            })
                            .detach();
                        }
                        Ok(crate::captions_generate::Outcome::Empty) => {
                            task.finish(Ok(()));
                            editor.message("No speech was found in the selected clips.", cx);
                        }
                        Err(crate::transcription::Failure::ModelMissing(_)) => {
                            task.finish(Err("A speech model is missing.".into()));
                            editor.speech_model_sheet(
                                "Captions need a speech model.",
                                ids.clone(),
                                cx,
                            );
                        }
                        Err(crate::transcription::Failure::Cancelled) => {
                            task.finish(Err("cancelled".into()));
                            editor.message("Caption generation was cancelled.", cx);
                        }
                        Err(error) => {
                            let text = error.to_string();
                            task.finish(Err(text.clone()));
                            editor.message(format!("Couldn’t generate captions. {text}"), cx);
                            crate::notifications::captions_finished(false, &text, cx);
                        }
                    }
                    cx.notify();
                })
                .is_ok();
            if !landed {
                // The editor window closed during transcription: settle the
                // row so it never stays running with its cancellation entry.
                let _ =
                    settle_task.finish(Err("The editor closed before captions were ready.".into()));
            }
        })
        .detach();
    }

    /// Settings › Transcription's Delete… confirmation on Linux.
    pub(crate) fn confirm_speech_delete(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(store) = pm_builtins::speech::store().cloned() else {
            return;
        };
        let status = store.status();
        let Some(model) = status["models"]
            .as_array()
            .and_then(|models| models.iter().find(|model| model["id"] == id))
            .cloned()
        else {
            return;
        };
        let name = model["name"].as_str().unwrap_or(id).to_owned();
        let size = pm_transcribe::store::format_bytes(model["size"].as_u64().unwrap_or(0));
        use crate::seams::alert::{Alert, AlertHost, Button};
        let alert = Alert::new(
            format!("Delete {name}?"),
            format!("This frees {size}. You can download it again at any time."),
            vec![
                Button::new("Cancel", false).default().cancel(),
                Button::new("Delete", true).destructive(),
            ],
        );
        let owner = self.window_ref();
        let answer = self.alert_host.show(&owner, alert, cx);
        let id = id.to_owned();
        cx.spawn(async move |this, cx| {
            if answer
                .answer
                .recv()
                .await
                .ok()
                .flatten()
                .is_some_and(|outcome| outcome.action)
            {
                let removed = cx
                    .background_executor()
                    .spawn(async move { store.remove(&id) })
                    .await;
                if let Err(error) = removed {
                    let _ = this.update(cx, |editor, cx| {
                        editor.failure("Captions", format!("Couldn’t delete {name}. {error}"), cx);
                    });
                }
            }
        })
        .detach();
    }

    pub(crate) fn add_caption(&mut self, cx: &mut Context<Self>) {
        let Some(doc) = self.captions_doc() else {
            return;
        };
        let at = self.time;
        let Some(layer) = self.captions_layer() else {
            let (layer_id, command) = cues_command("Captions", json!([]), None, None);
            let cue = pm_kernel::new_id("cue");
            let insert = edit(
                &layer_id,
                CaptionEdit::Insert(model(
                    json!([{"id":cue,"start":at,"end":at + 2.,"text":"Caption"}]),
                )),
            );
            self.captions_apply(
                "Add Caption",
                vec![command, insert],
                move |editor, cx| editor.after_caption_add(layer_id, cue, cx),
                cx,
            );
            return;
        };
        if layer.locked {
            self.message("Unlock the captions layer to add a caption.", cx);
            return;
        }
        let (start, end) = match add_span(&layer, at, doc.fps) {
            Ok(span) => span,
            Err(message) => {
                self.message(message, cx);
                return;
            }
        };
        let cue = pm_kernel::new_id("cue");
        let command = edit(
            &layer.id,
            CaptionEdit::Insert(model(
                json!([{"id":cue,"start":start,"end":end,"text":"Caption"}]),
            )),
        );
        let layer_id = layer.id.clone();
        self.captions_apply(
            "Add Caption",
            vec![command],
            move |editor, cx| editor.after_caption_add(layer_id, cue, cx),
            cx,
        );
    }

    fn after_caption_add(&mut self, layer: String, cue: String, cx: &mut Context<Self>) {
        self.captions.chosen = Some(layer.clone());
        self.captions.selection.layer_id = Some(layer.clone());
        self.captions.selection.cues = [cue.clone()].into_iter().collect();
        self.captions_select_only(&layer, cx);
        self.captions.pending_edit = Some((layer, cue));
        cx.notify();
    }

    pub(crate) fn split_caption_at_playhead(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(layer) = self.captions_layer() else {
            return false;
        };
        let Some(stamp) = self.captions_stamp() else {
            return false;
        };
        let time = self.time;
        let Ok(plan) = backing::split(stamp, &layer, &self.captions.selection, time) else {
            self.message("Select the caption at the playhead to split it.", cx);
            return true;
        };
        let id = plan.wire["id"].as_str().unwrap_or_default().to_owned();
        let tail = pm_kernel::new_id("cue");
        let command = edit(
            &layer.id,
            CaptionEdit::SplitWithId {
                id: id.clone(),
                at: time,
                tail_id: tail.clone(),
            },
        );
        let layer_id = layer.id.clone();
        self.captions_apply(
            "Split Caption",
            vec![command],
            move |editor, _| {
                editor.captions.selection.layer_id = Some(layer_id);
                editor.captions.selection.cues = [id, tail].into_iter().collect();
            },
            cx,
        );
        true
    }

    pub(crate) fn delete_captions(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(layer) = self.captions_layer() else {
            return false;
        };
        let selected = self.captions_selected_layers();
        let Some(stamp) = self.captions_stamp() else {
            return false;
        };
        if backing::delete_selected(stamp, &layer, &self.captions.selection, &selected).is_err() {
            self.message("Select a caption to delete it.", cx);
            return true;
        }
        let ids: Vec<String> = self.captions.selection.cues.iter().cloned().collect();
        let count = ids.len();
        let label = if count == 1 {
            "Delete Caption"
        } else {
            "Delete Captions"
        };
        self.captions_apply(
            label,
            vec![edit(&layer.id, CaptionEdit::Delete(ids))],
            move |editor, cx| {
                editor.captions.selection.cues.clear();
                editor.message(
                    if count == 1 {
                        "Deleted 1 caption.".to_owned()
                    } else {
                        format!("Deleted {count} captions.")
                    },
                    cx,
                );
            },
            cx,
        );
        true
    }

    pub(crate) fn begin_caption_edit(&mut self, layer: &Layer, cue: &str, cx: &mut Context<Self>) {
        if self
            .captions
            .editing
            .as_ref()
            .is_some_and(|edit| edit.layer == layer.id && edit.cue == cue)
        {
            return;
        }
        self.captions.editing = None;
        let text = layer
            .cues
            .iter()
            .find(|cue_model| cue_model.id == cue)
            .map(|cue_model| cue_model.text.clone())
            .unwrap_or_default();
        let tokens = pm_shell::scale().clone();
        let view = cx.new(|cx| {
            TextInputView::with_kind(
                TextInputKind::Composer,
                "Caption text",
                text.clone(),
                tokens,
                cx,
            )
        });
        let events = cx.subscribe(&view, |editor, _, event: &TextEvent, cx| match event {
            TextEvent::Committed(_) | TextEvent::Submitted(_) => {
                editor.finish_caption_composer(true, cx)
            }
            TextEvent::Cancelled => editor.finish_caption_composer(false, cx),
            _ => {}
        });
        self.captions.editing = Some(EditingCaption {
            layer: layer.id.clone(),
            cue: cue.into(),
            original: text,
            focused: false,
            view,
            _events: events,
        });
        cx.notify();
    }

    pub(crate) fn finish_caption_composer(&mut self, save: bool, cx: &mut Context<Self>) {
        let Some(editing) = self.captions.editing.take() else {
            return;
        };
        if !save {
            cx.notify();
            return;
        }
        let text = editing.view.read(cx).editing_text();
        if text == editing.original {
            cx.notify();
            return;
        }
        let Some(doc) = self.captions_doc() else {
            return;
        };
        let Some(layer) = doc.layers.iter().find(|layer| layer.id == editing.layer) else {
            return;
        };
        if layer
            .cues
            .iter()
            .find(|cue| cue.id == editing.cue)
            .map(|cue| &cue.text)
            != Some(&editing.original)
        {
            self.message("The caption changed while you were editing it.", cx);
            return;
        }
        if layer.locked {
            self.message("Unlock the captions layer to edit it.", cx);
            return;
        }
        let command = edit(
            &editing.layer,
            CaptionEdit::Update(model(json!([{"id":editing.cue,"text":text}]))),
        );
        self.captions_apply("Edit Caption", vec![command], |_, _| {}, cx);
    }

    pub(crate) fn timing_editor(
        &mut self,
        layer: &Layer,
        cue: &pm_captions::CaptionCue,
        cx: &mut Context<Self>,
    ) -> (Entity<TextInputView>, Entity<TextInputView>) {
        let stale = self
            .captions
            .timing
            .as_ref()
            .is_none_or(|timing| timing.layer != layer.id || timing.cue != cue.id);
        if stale {
            let tokens = pm_shell::scale().clone();
            let start_text = format!("{:.3}", layer.from + cue.start);
            let end_text = format!("{:.3}", layer.from + cue.end);
            let start = cx.new(|cx| {
                TextInputView::with_kind(
                    TextInputKind::DenseNumber,
                    "Caption start",
                    start_text,
                    tokens.clone(),
                    cx,
                )
            });
            let end = cx.new(|cx| {
                TextInputView::with_kind(
                    TextInputKind::DenseNumber,
                    "Caption end",
                    end_text,
                    tokens,
                    cx,
                )
            });
            let start_events = cx.subscribe(&start, |editor, _, event: &TextEvent, cx| {
                if matches!(event, TextEvent::Committed(_)) {
                    editor.commit_caption_timing(cx);
                }
            });
            let end_events = cx.subscribe(&end, |editor, _, event: &TextEvent, cx| {
                if matches!(event, TextEvent::Committed(_)) {
                    editor.commit_caption_timing(cx);
                }
            });
            self.captions.timing = Some(TimingEditor {
                layer: layer.id.clone(),
                cue: cue.id.clone(),
                start,
                end,
                _start_events: start_events,
                _end_events: end_events,
            });
        }
        let timing = self
            .captions
            .timing
            .as_ref()
            .expect("timing editor just created");
        let start_text = format!("{:.3}", layer.from + cue.start);
        let end_text = format!("{:.3}", layer.from + cue.end);
        if !timing.start.read(cx).is_editing() && timing.start.read(cx).editing_text() != start_text
        {
            timing.start.update(cx, |field, cx| {
                field.set_value(&start_text, cx);
            });
        }
        if !timing.end.read(cx).is_editing() && timing.end.read(cx).editing_text() != end_text {
            timing.end.update(cx, |field, cx| {
                field.set_value(&end_text, cx);
            });
        }
        (timing.start.clone(), timing.end.clone())
    }

    pub(crate) fn commit_caption_timing(&mut self, cx: &mut Context<Self>) {
        let Some(timing) = self.captions.timing.as_ref() else {
            return;
        };
        let layer_id = timing.layer.clone();
        let cue = timing.cue.clone();
        let comp_start = parse_seconds(&timing.start.read(cx).editing_text());
        let comp_end = parse_seconds(&timing.end.read(cx).editing_text());
        let (Some(comp_start), Some(comp_end)) = (comp_start, comp_end) else {
            self.message("Caption times must be numbers of seconds.", cx);
            return;
        };
        if comp_start >= comp_end {
            self.message("A caption’s start must be before its end.", cx);
            return;
        }
        let command = edit(
            &layer_id,
            CaptionEdit::Update(model(json!([{"id":cue,"start":comp_start,"end":comp_end}]))),
        );
        self.captions_apply("Edit Caption Timing", vec![command], |_, _| {}, cx);
    }

    pub(crate) fn pick_captions_import(&mut self, cx: &mut Context<Self>) {
        if self.published.is_none() {
            return;
        }
        let owner = self.window_ref();
        let mut io = crate::platform::linux::io(cx);
        let rx = io.pick(
            &owner,
            PickKind::Files {
                extensions: CAPTION_EXTENSIONS
                    .iter()
                    .map(|extension| extension.to_string())
                    .collect(),
                multiple: false,
                folders: false,
            },
        );
        cx.spawn(async move |this, cx| match rx.recv().await {
            Ok(result) => match single_picked_path(result) {
                Ok(Some(path)) => {
                    let _ = cx.update(|cx| {
                        let _ = this.update(cx, |editor, cx| {
                            editor.import_caption_file(path, 0.0, cx);
                        });
                    });
                }
                Ok(None) => {}
                Err(error) => {
                    let _ = cx.update(|cx| {
                        let _ = this.update(cx, |editor, cx| {
                            editor.failure("Import Captions", error.to_string(), cx);
                        });
                    });
                }
            },
            Err(_) => {}
        })
        .detach();
    }

    pub(crate) fn import_caption_files(
        &mut self,
        paths: Vec<PathBuf>,
        at: f64,
        cx: &mut Context<Self>,
    ) {
        let captions = caption_paths(&paths);
        if captions.is_empty() {
            self.failure(
                "Import Captions",
                "Choose an SRT (.srt) or WebVTT (.vtt) caption file.",
                cx,
            );
            return;
        }
        if captions.len() == 1 {
            self.import_caption_file(captions[0].clone(), at, cx);
        } else {
            self.import_caption_files_batch(captions, at, cx);
        }
    }

    /// Multiple dropped caption files import in one transaction so their
    /// expected revisions cannot race one another.
    fn import_caption_files_batch(&mut self, paths: Vec<PathBuf>, at: f64, cx: &mut Context<Self>) {
        let Some(stamp) = self.captions_stamp() else {
            return;
        };
        let files = paths.len();
        let lease = system_file_drops().lease_for_paths(&paths);
        let task = cx.background_executor().spawn(async move {
            let _lease = lease;
            let mut imports = Vec::with_capacity(paths.len());
            for path in paths {
                let bytes = std::fs::read(&path).ok()?;
                let name = file_name(&path);
                imports.push(backing::Import::parse(
                    stamp.clone(),
                    decode_text(bytes),
                    name,
                ));
            }
            Some(imports)
        });
        self.message(format!("Importing {files} caption files…"), cx);
        cx.spawn(async move |this, cx| {
            let imports = task.await;
            let _ = this.update(cx, |editor, cx| {
                let Some(imports) = imports else {
                    editor.failure("Import Captions", "Couldn’t read the caption files.", cx);
                    return;
                };
                let Some(current) = editor.captions_stamp() else {
                    return;
                };
                let at = at.max(0.0);
                let mut commands = Vec::with_capacity(imports.len());
                let mut first_layer = None;
                let mut cues = 0usize;
                let mut skipped = 0usize;
                for import in imports {
                    if import.command(&current, at).is_err() {
                        let message = if import.parsed.cues.is_empty() {
                            format!("No captions found in {}", import.name)
                        } else {
                            "Couldn’t import captions.".into()
                        };
                        editor.failure("Import Captions", message, cx);
                        return;
                    }
                    cues += import.parsed.cues.len();
                    skipped += import.parsed.skipped;
                    let (name, language) = file_info(&import.name);
                    let (id, command) =
                        import_command(import.original, import.parsed.format, at, name, language);
                    first_layer.get_or_insert(id);
                    commands.push(command);
                }
                editor.captions_apply(
                    "Import Captions",
                    commands,
                    move |editor, cx| {
                        if let Some(id) = first_layer {
                            editor.captions.chosen = Some(id.clone());
                            editor.captions_select_only(&id, cx);
                        }
                        let noun = if cues == 1 { "caption" } else { "captions" };
                        let skipped = if skipped > 0 {
                            format!(" · {skipped} unreadable skipped")
                        } else {
                            String::new()
                        };
                        editor.message(format!("Imported {cues} {noun}{skipped}"), cx);
                    },
                    cx,
                );
            });
        })
        .detach();
    }

    /// Reads, parses and imports one caption file as a new layer at `at`.
    pub(crate) fn import_caption_file(&mut self, path: PathBuf, at: f64, cx: &mut Context<Self>) {
        let Some(stamp) = self.captions_stamp() else {
            return;
        };
        if !is_caption_file(&path) {
            self.failure(
                "Import Captions",
                "Choose an SRT (.srt) or WebVTT (.vtt) caption file.",
                cx,
            );
            return;
        }
        let name = file_name(&path);
        let lease = system_file_drops().lease_for_paths(std::slice::from_ref(&path));
        let read_path = path.clone();
        let task = cx.background_executor().spawn(async move {
            let _lease = lease;
            let text = decode_text(std::fs::read(&read_path).ok()?);
            Some(backing::Import::parse(stamp, text, name))
        });
        self.message(format!("Importing {}…", file_name(&path)), cx);
        cx.spawn(async move |this, cx| {
            let import = task.await;
            let _ = this.update(cx, |editor, cx| {
                let Some(import) = import else {
                    editor.failure("Import Captions", "Couldn’t read the caption file.", cx);
                    return;
                };
                let Some(current) = editor.captions_stamp() else {
                    return;
                };
                let at = at.max(0.0);
                if import.command(&current, at).is_err() {
                    let message = if import.parsed.cues.is_empty() {
                        format!("No captions found in {}", import.name)
                    } else {
                        "Couldn’t import captions.".into()
                    };
                    editor.failure("Import Captions", message, cx);
                    return;
                }
                let count = import.parsed.cues.len();
                let skipped = import.parsed.skipped;
                let (name, language) = file_info(&import.name);
                let (id, command) =
                    import_command(import.original, import.parsed.format, at, name, language);
                editor.captions_apply(
                    "Import Captions",
                    vec![command],
                    move |editor, cx| {
                        editor.captions.chosen = Some(id.clone());
                        editor.captions_select_only(&id, cx);
                        let noun = if count == 1 { "caption" } else { "captions" };
                        let skipped = if skipped > 0 {
                            format!(" · {skipped} unreadable skipped")
                        } else {
                            String::new()
                        };
                        editor.message(format!("Imported {count} {noun}{skipped}"), cx);
                    },
                    cx,
                );
            });
        })
        .detach();
    }

    pub(crate) fn show_captions_export_sheet(&mut self, owner: WindowRef, cx: &mut Context<Self>) {
        if self.captions.export_sheet.is_some() {
            return;
        }
        let Some(doc) = self.captions_doc() else {
            return;
        };
        let layers: Vec<(String, String)> = doc
            .layers
            .iter()
            .zip(doc.names.iter())
            .filter(|(layer, _)| !layer.cues.is_empty())
            .map(|(layer, name)| (layer.id.clone(), name.clone()))
            .collect();
        if layers.is_empty() {
            self.message("There are no captions to export.", cx);
            return;
        }
        let selected = self.captions_selected_layers();
        let target_position = selected
            .first()
            .and_then(|selected| layers.iter().position(|(id, _)| id == selected))
            .unwrap_or(0);
        let layer_names: Vec<String> = layers.iter().map(|(_, name)| name.clone()).collect();
        let mut rows = Vec::new();
        if layers.len() > 1 {
            rows.push(SheetRowSpec::Popup(SheetPopupRow {
                id: "layer".into(),
                label: "Captions Layer".into(),
                items: layer_names,
                selected: target_position,
                enabled: true,
                note: None,
            }));
        }
        rows.extend([
            SheetRowSpec::Popup(SheetPopupRow {
                id: "format".into(),
                label: "Format".into(),
                items: vec!["SRT (.srt)".into(), "WebVTT (.vtt)".into()],
                selected: 0,
                enabled: true,
                note: None,
            }),
            SheetRowSpec::Choice(SheetChoiceRow {
                id: "work-area".into(),
                label: "Work area only".into(),
                selected: doc.work.is_some(),
                enabled: doc.work.is_some(),
                style: SheetChoiceStyle::Checkbox,
                note: None,
            }),
            SheetRowSpec::Button(SheetButtonSpec::action("cancel", "Cancel", false, true)),
            SheetRowSpec::Button(SheetButtonSpec::action("export", "Export…", true, false)),
        ]);
        let blueprint = SheetBlueprint {
            title: "Export Captions".into(),
            line: Some("Write one caption layer as an SRT or WebVTT file.".into()),
            warning: None,
            wide: false,
            rows,
            footer: vec!["cancel".into(), "export".into()],
            footer_leading: None,
            sheet_keys: true,
        };
        let layers_for_sheet: Vec<String> = layers.iter().map(|(id, _)| id.clone()).collect();
        let fallback_layer = layers_for_sheet[target_position].clone();
        let work = doc.work;
        match self.sheet_host.open_blueprint(&owner, blueprint, None) {
            Ok(handle) => {
                let id = handle.id;
                self.captions.export_sheet = Some(id);
                self.sheet_host.notify(cx);
                cx.notify();
                let events = handle.events;
                cx.spawn(async move |this, cx| {
                    while let Ok(event) = events.recv().await {
                        let mut close = false;
                        let mut export = None;
                        let _ = cx.update(|cx| {
                            let _ = this.update(cx, |editor, _cx| {
                                match event {
                                    SheetEvent::Action(action) if action == "export" => {
                                        let layer_choice = editor
                                            .sheet_host
                                            .popup(id, "layer")
                                            .unwrap_or(target_position);
                                        let format_choice =
                                            editor.sheet_host.popup(id, "format").unwrap_or(0);
                                        let work_only = editor.sheet_host.choice(id, "work-area");
                                        let layer = layers_for_sheet
                                            .get(layer_choice)
                                            .cloned()
                                            .unwrap_or_else(|| fallback_layer.clone());
                                        let format = if format_choice == 1 {
                                            CaptionFormat::Vtt
                                        } else {
                                            CaptionFormat::Srt
                                        };
                                        let range = work_only.then_some(work).flatten();
                                        export = Some((layer, format, range));
                                        close = true;
                                        editor.sheet_host.close(id);
                                    }
                                    SheetEvent::Action(action) if action == "cancel" => {
                                        close = true;
                                        editor.sheet_host.close(id);
                                    }
                                    SheetEvent::Cancelled => close = true,
                                    _ => {}
                                }
                                if close {
                                    editor.captions.export_sheet = None;
                                    editor.sheet_host.notify(_cx);
                                    _cx.notify();
                                }
                            });
                        });
                        if let Some((layer, format, range)) = export {
                            let _ = cx.update(|cx| {
                                let _ = this.update(cx, |editor, cx| {
                                    editor.save_caption_file(layer, format, range, cx);
                                });
                            });
                        }
                        if close {
                            break;
                        }
                    }
                })
                .detach();
            }
            Err(error) => self.failure("Export Captions", error.to_string(), cx),
        }
    }

    fn caption_project_file(&self) -> Option<PathBuf> {
        self.published.as_ref()?.path.clone()
    }

    fn save_caption_file(
        &mut self,
        layer_id: String,
        format: CaptionFormat,
        range: Option<[f64; 2]>,
        cx: &mut Context<Self>,
    ) {
        let Some(doc) = self.captions_doc() else {
            return;
        };
        let Some(layer) = doc.layers.iter().position(|layer| layer.id == layer_id) else {
            self.failure(
                "Export Captions",
                "The caption layer is no longer in the project.",
                cx,
            );
            return;
        };
        let layer_doc = &doc.layers[layer];
        let text = match sidecar_text(layer_doc, format, range) {
            Ok(text) if !text.is_empty() => text,
            Ok(_) => {
                self.message("There are no captions in that range.", cx);
                return;
            }
            Err(error) => {
                self.failure("Export Captions", error, cx);
                return;
            }
        };
        let base = Path::new(&doc.project)
            .file_stem()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| doc.project.clone());
        let suffix = if doc
            .layers
            .iter()
            .filter(|layer| !layer.cues.is_empty())
            .count()
            > 1
        {
            format!(
                "-{}",
                slug(doc.languages[layer].as_deref().unwrap_or(&doc.names[layer]))
            )
        } else {
            String::new()
        };
        let suggested = format!(
            "{base}{suffix}.{}",
            match format {
                CaptionFormat::Srt => "srt",
                CaptionFormat::Vtt => "vtt",
            }
        );
        let file = self.caption_project_file();
        let key = document_paths::export_key(
            &self
                .published
                .as_ref()
                .map_or("captions".into(), |p| p.project.clone()),
            file.as_deref(),
        );
        let start = document_paths::export_folder(&self.profile, &key, file.as_deref(), None);
        let owner = self.window_ref();
        let mut io = crate::platform::linux::io(cx);
        let rx = io.pick(
            &owner,
            PickKind::Save {
                suggested_name: suggested,
                start: Some(start),
            },
        );
        let profile = self.profile.clone();
        cx.spawn(async move |this, cx| {
            let picked = match rx.recv().await {
                Ok(result) => match single_picked_path(result) {
                    Ok(path) => path,
                    Err(error) => {
                        let _ = cx.update(|cx| {
                            let _ = this.update(cx, |editor, cx| {
                                editor.failure("Export Captions", error.to_string(), cx);
                            });
                        });
                        return;
                    }
                },
                Err(_) => None,
            };
            let Some(path) = picked else {
                return;
            };
            if let Some(error) = export_path_error(&path, format) {
                let _ = cx.update(|cx| {
                    let _ = this.update(cx, |editor, cx| {
                        editor.failure("Export Captions", error, cx);
                    });
                });
                return;
            }
            let write_path = path.clone();
            let written = cx
                .background_executor()
                .spawn(async move { write_file(&write_path, text.as_bytes()) })
                .await;
            let _ = cx.update(|cx| {
                let _ = this.update(cx, |editor, cx| match written {
                    Ok(()) => {
                        document_paths::remember(&profile, Some(&key), &path);
                        editor.message(format!("Exported {}", file_name(&path)), cx);
                    }
                    Err(error) => editor.failure("Export Captions", error.to_string(), cx),
                });
            });
        })
        .detach();
    }

    #[cfg(test)]
    pub(crate) fn caption_editing_view_for_test(&self) -> Option<Entity<TextInputView>> {
        self.captions
            .editing
            .as_ref()
            .map(|editing| editing.view.clone())
    }

    fn captions_empty_panel_element(
        &mut self,
        tokens: &Tokens,
        text: &'static str,
        detail: Option<&'static str>,
        interactive: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let actions = interactive.then(|| {
            div()
                .flex()
                .gap(px(tokens.space.sm))
                .child(caption_button(
                    "caption-empty-add",
                    "Add",
                    tokens.clone(),
                    cx,
                    |editor, cx| editor.add_caption(cx),
                ))
                .child(caption_button(
                    "caption-empty-import",
                    "Import…",
                    tokens.clone(),
                    cx,
                    |editor, cx| editor.pick_captions_import(cx),
                ))
                .child(caption_button(
                    "caption-empty-generate",
                    "Generate…",
                    tokens.clone(),
                    cx,
                    |editor, cx| editor.generate_captions(None, cx),
                ))
                .into_any_element()
        });
        let panel = caption_empty_panel(tokens, text, detail, actions);
        if !interactive {
            return panel;
        }
        div()
            .size_full()
            .on_drop(cx.listener(|editor, paths: &ExternalPaths, _, cx| {
                cx.stop_propagation();
                editor.import_caption_files(paths.paths().to_vec(), editor.time, cx);
            }))
            .child(panel)
            .into_any_element()
    }

    pub(crate) fn captions_panel_element(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tokens = pm_shell::scale().clone();
        if self.captions.panel_focus.is_none() {
            self.captions.panel_focus = Some(cx.focus_handle());
        }
        let Some(doc) = self.captions_doc() else {
            return self.captions_empty_panel_element(
                &tokens,
                "Open a project to edit captions.",
                None,
                false,
                cx,
            );
        };
        if let Some((layer_id, cue)) = self.captions.pending_edit.clone()
            && let Some(layer) = doc
                .layers
                .iter()
                .find(|layer| layer.id == layer_id)
                .filter(|layer| layer.cues.iter().any(|model| model.id == cue))
                .cloned()
        {
            self.captions.pending_edit = None;
            self.begin_caption_edit(&layer, &cue, cx);
        }
        let Some(layer) = self.captions_layer() else {
            return self.captions_empty_panel_element(
                &tokens,
                "No captions layer yet.",
                Some("Add a caption or import an SRT or WebVTT file."),
                true,
                cx,
            );
        };
        let shown = backing::shown(&layer, &self.captions.query);
        let fps = doc.fps;
        let mut list = div()
            .id("captions-cue-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(tokens.space.xs))
            .p(px(PANEL_PADDING));
        if shown.is_empty() {
            let empty = if self.captions.query.trim().is_empty() {
                "No captions on this layer yet."
            } else {
                "No captions match the search."
            };
            list = list.child(
                div()
                    .pt(px(tokens.space.xl))
                    .px(px(tokens.space.lg))
                    .text_size(px(tokens.typography.body))
                    .text_color(rgb(tokens.colors.secondary))
                    .child(empty),
            );
        }
        for (_, cue) in shown {
            let cue_id = cue.id.clone();
            let selected = self.captions.selection.cues.contains(&cue.id)
                && self.captions.selection.layer_id.as_deref() == Some(layer.id.as_str());
            let current = self.time >= layer.from + cue.start && self.time < layer.from + cue.end;
            let editing_here = self
                .captions
                .editing
                .as_ref()
                .is_some_and(|edit| edit.layer == layer.id && edit.cue == cue.id);
            let fill = if selected {
                tokens.colors.selected_fill
            } else if current {
                tokens.colors.hover
            } else {
                tokens.colors.panel_secondary
            };
            let radius = tokens
                .radius
                .nested(tokens.metrics.panel_radius, PANEL_PADDING);
            let time_text = format!(
                "{} – {}",
                timecode(layer.from + cue.start, fps),
                timecode(layer.from + cue.end, fps)
            );
            let preview = if cue.text.trim().is_empty() {
                "Empty caption".into()
            } else {
                cue.text.clone()
            };
            let mut body = div().flex().flex_col().gap(px(tokens.space.xs)).child(
                div()
                    .text_size(px(tokens.typography.minimum))
                    .text_color(rgb(tokens.colors.muted))
                    .child(time_text),
            );
            if editing_here {
                if let Some(editing) = self.captions.editing.as_ref() {
                    let view = editing.view.clone();
                    if !editing.focused {
                        view.update(cx, |field, cx| {
                            field.begin_editing_selecting_all(cx);
                            field.focus_input(window, cx);
                        });
                        if let Some(editing) = self.captions.editing.as_mut() {
                            editing.focused = true;
                        }
                    }
                    body = body.child(view);
                }
            } else {
                body = body.child(
                    div()
                        .text_size(px(tokens.typography.body))
                        .text_color(rgb(tokens.colors.text))
                        .line_height(px(tokens.typography.body * tokens.typography.dense_leading))
                        .child(preview),
                );
            }
            if selected && self.captions.selection.cues.len() == 1 {
                let (start, end) = self.timing_editor(&layer, cue, cx);
                body = body.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(tokens.space.sm))
                        .child(caption_timing_label("Start", &tokens))
                        .child(div().w(px(72.)).child(start))
                        .child(caption_timing_label("End", &tokens))
                        .child(div().w(px(72.)).child(end)),
                );
            }
            let click_layer = layer.id.clone();
            let click_cue = cue_id.clone();
            list = list.child(
                div()
                    .id(format!("caption-row-{cue_id}"))
                    .rounded(px(radius))
                    .px(px(tokens.space.md))
                    .py(px(tokens.space.sm))
                    .min_h(px(ROW_HEIGHT))
                    .bg(rgb(fill))
                    .hover_style(|style| style.bg(rgb(tokens.colors.hover)))
                    .cursor(gpui::CursorStyle::PointingHand)
                    .on_click(cx.listener(move |editor, event: &ClickEvent, _, cx| {
                        editor.captions_select_by_id(
                            &click_layer,
                            &click_cue,
                            SelectionMode::Replace,
                            cx,
                        );
                        if event.click_count() >= 2 {
                            editor.begin_caption_edit_by_id(&click_layer, &click_cue, cx);
                        }
                    }))
                    .child(body),
            );
        }

        let search = self.captions_search_field(cx);
        let import_button = caption_button(
            "caption-import",
            "Import…",
            tokens.clone(),
            cx,
            |editor, cx| {
                editor.pick_captions_import(cx);
            },
        );
        let export_owner = self.window_ref();
        let export_button = caption_button(
            "caption-export",
            "Export…",
            tokens.clone(),
            cx,
            move |editor, cx| {
                editor.show_captions_export_sheet(export_owner.clone(), cx);
            },
        );
        let add_button = caption_button("caption-add", "Add", tokens.clone(), cx, |editor, cx| {
            editor.add_caption(cx);
        });
        let split_button = caption_button(
            "caption-split",
            "Split",
            tokens.clone(),
            cx,
            |editor, cx| {
                editor.split_caption_at_playhead(cx);
            },
        );
        let delete_button = caption_button(
            "caption-delete",
            "Delete",
            tokens.clone(),
            cx,
            |editor, cx| {
                editor.delete_captions(cx);
            },
        );
        let generate_button = caption_button(
            "caption-generate",
            "Generate…",
            tokens.clone(),
            cx,
            |editor, cx| {
                editor.generate_captions(None, cx);
            },
        );

        let mut layer_bar = div().flex().items_center().gap(px(tokens.space.xs));
        if doc.layers.len() > 1 {
            for caption_layer in doc.layers.iter() {
                let id = caption_layer.id.clone();
                let label = doc
                    .names
                    .iter()
                    .zip(doc.layers.iter())
                    .find(|(_, candidate)| candidate.id == id)
                    .map(|(name, _)| name.clone())
                    .unwrap_or_else(|| "Captions".into());
                let chosen = id == layer.id;
                let fill = if chosen {
                    tokens.colors.selected_fill
                } else {
                    tokens.colors.panel_secondary
                };
                layer_bar = layer_bar.child(
                    div()
                        .id(format!("caption-layer-{id}"))
                        .rounded(px(tokens.radius.md))
                        .px(px(tokens.space.sm))
                        .h(px(tokens.metrics.control))
                        .flex()
                        .items_center()
                        .bg(rgb(fill))
                        .cursor(gpui::CursorStyle::PointingHand)
                        .text_size(px(tokens.typography.label))
                        .text_color(rgb(tokens.colors.text))
                        .on_click(cx.listener(move |editor, _, _, cx| {
                            editor.captions.chosen = Some(id.clone());
                            editor.captions.selection = backing::Selection::default();
                            editor.captions.reset_transient();
                            editor.captions_select_only(&id, cx);
                            cx.notify();
                        }))
                        .child(label),
                );
            }
        }

        div()
            .key_context("CaptionsPanel")
            .track_focus(&self.captions.panel_focus.clone().expect("panel focus just created"))
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(tokens.colors.panel))
            .on_key_down(cx.listener(|editor, event: &KeyDownEvent, _, cx| {
                if matches!(event.keystroke.key.as_str(), "delete" | "backspace")
                    && !editor.captions.selection.cues.is_empty()
                    && editor.delete_captions(cx)
                {
                    cx.stop_propagation();
                }
            }))
            .on_drop(cx.listener(|editor, paths: &ExternalPaths, _, cx| {
                cx.stop_propagation();
                editor.import_caption_files(paths.paths().to_vec(), editor.time, cx);
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(tokens.space.xs))
                    .px(px(tokens.space.sm))
                    .py(px(tokens.space.xs))
                    .border_b_1()
                    .border_color(rgb(tokens.colors.separator))
                    .child(div().w(px(150.)).child(search))
                    .child(div().flex_1())
                    .child(add_button)
                    .child(split_button)
                    .child(delete_button),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(tokens.space.xs))
                    .px(px(tokens.space.sm))
                    .pb(px(tokens.space.xs))
                    .child(import_button)
                    .child(export_button)
                    .child(generate_button)
                    .child(div().flex_1())
                    .child(layer_bar),
            )
            .child(
                div()
                    .px(px(tokens.space.sm))
                    .pb(px(tokens.space.xs))
                    .text_size(px(tokens.typography.minimum))
                    .text_color(rgb(tokens.colors.muted))
                    .child("Double-click a caption to edit it. Drop .srt or .vtt files here to import."),
            )
            .child(list)
            .into_any_element()
    }
}

fn caption_empty_panel(
    tokens: &Tokens,
    text: &'static str,
    detail: Option<&'static str>,
    actions: Option<AnyElement>,
) -> AnyElement {
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(tokens.space.sm))
        .bg(rgb(tokens.colors.panel))
        .child(
            div()
                .text_size(px(tokens.typography.body))
                .text_color(rgb(tokens.colors.secondary))
                .child(text),
        )
        .when_some(detail, |panel, detail| {
            panel.child(
                div()
                    .text_size(px(tokens.typography.minimum))
                    .text_color(rgb(tokens.colors.muted))
                    .child(detail),
            )
        })
        .when_some(actions, |panel, actions| panel.child(actions))
        .into_any_element()
}

fn caption_timing_label(text: &'static str, tokens: &Tokens) -> Div {
    div()
        .text_size(px(tokens.typography.minimum))
        .text_color(rgb(tokens.colors.muted))
        .child(text)
}

fn caption_button(
    id: &'static str,
    label: &'static str,
    tokens: Tokens,
    cx: &mut Context<Editor>,
    action: impl Fn(&mut Editor, &mut Context<Editor>) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(tokens.metrics.control))
        .px(px(tokens.space.sm))
        .rounded(px(tokens.radius.md))
        .bg(rgb(tokens.colors.panel_secondary))
        .hover_style(|style| style.bg(rgb(tokens.colors.hover)))
        .active_style(|style| style.bg(rgb(tokens.colors.selected_fill)))
        .cursor(gpui::CursorStyle::PointingHand)
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(tokens.typography.label))
        .text_color(rgb(tokens.colors.text))
        .on_click(cx.listener(move |editor, _, _, cx| action(editor, cx)))
        .child(label)
}

#[cfg(test)]
mod tests {
    use super::{
        caption_paths, edit, export_path_error, import_command, model, parse_seconds,
        single_picked_path,
    };
    use crate::platform::PickError;
    use pm_captions::{CaptionFormat, WriteOptions, format_captions, parse_captions};
    use pm_kernel::Command;
    use pm_kernel::commands::captions::{CaptionCommand, CaptionEdit, CueSource};
    use serde_json::json;
    use std::path::{Path, PathBuf};

    #[test]
    fn caption_path_partition_accepts_only_srt_and_vtt_case_insensitively() {
        let paths = vec![
            PathBuf::from("/tmp/a.srt"),
            PathBuf::from("/tmp/b.VTT"),
            PathBuf::from("/tmp/c.txt"),
            PathBuf::from("/tmp/d"),
        ];
        assert_eq!(caption_paths(&paths), paths[..2]);
    }

    #[test]
    fn export_path_must_match_the_chosen_caption_format() {
        assert!(export_path_error(Path::new("/tmp/out.srt"), CaptionFormat::Srt).is_none());
        assert!(export_path_error(Path::new("/tmp/out.vtt"), CaptionFormat::Vtt).is_none());
        assert!(export_path_error(Path::new("/tmp/out.vtt"), CaptionFormat::Srt).is_some());
        assert!(export_path_error(Path::new("/tmp/out"), CaptionFormat::Srt).is_some());
    }

    #[test]
    fn picker_cancellation_yields_no_path_and_no_import_or_export_write() {
        assert_eq!(single_picked_path(Ok(None)), Ok(None));
        assert_eq!(single_picked_path(Ok(Some(vec![]))), Ok(None));
        assert_eq!(
            single_picked_path(Ok(Some(vec![PathBuf::from("/tmp/a.srt")]))),
            Ok(Some(PathBuf::from("/tmp/a.srt")))
        );
        assert_eq!(
            single_picked_path(Err(PickError::Unavailable)),
            Err(PickError::Unavailable)
        );
    }

    #[test]
    fn parse_seconds_refuses_non_finite_and_non_numeric_values() {
        assert_eq!(parse_seconds(" 1.25 "), Some(1.25));
        assert_eq!(parse_seconds("nan"), None);
        assert_eq!(parse_seconds("inf"), None);
        assert_eq!(parse_seconds("caption"), None);
    }

    #[test]
    fn bom_and_crlf_srt_round_trip_through_the_shared_parser() {
        let text = "\u{feff}1\r\n00:00:00,500 --> 00:00:02,000\r\nHello\r\nworld\r\n\r\n";
        let parsed = parse_captions(text, Some(CaptionFormat::Srt), "fixture.srt");
        assert_eq!(parsed.skipped, 0);
        assert_eq!(parsed.cues[0].text, "Hello\nworld");
        let written = format_captions(CaptionFormat::Srt, &parsed.cues, &WriteOptions::default());
        let reparsed = parse_captions(&written, Some(CaptionFormat::Srt), "roundtrip.srt");
        assert_eq!(reparsed.cues, parsed.cues);
    }

    #[test]
    fn malformed_caption_input_is_empty_but_reported_as_skipped() {
        let parsed = parse_captions("not a caption file\n00:xx --> nowhere\n", None, "bad.srt");
        assert!(parsed.cues.is_empty());
        assert!(parsed.skipped > 0);
    }

    #[test]
    fn caption_update_command_uses_the_kernel_edit_shape() {
        let command = edit(
            "captions",
            CaptionEdit::Update(model(
                json!([{"id":"a","start":1.0,"end":3.0,"text":"edited"}]),
            )),
        );
        let Command::Caption(CaptionCommand::Edit { layer_id, edit }) = command else {
            panic!("expected an edit_captions kernel command");
        };
        assert_eq!(layer_id, "captions");
        assert!(matches!(edit, CaptionEdit::Update(_)));
    }

    #[test]
    fn import_command_carries_the_original_text_and_offset() {
        let (_id, command) = import_command(
            "1\n00:00:00,000 --> 00:00:01,000\nhello\n".into(),
            CaptionFormat::Srt,
            5.0,
            "hello".into(),
            Some("en".into()),
        );
        let Command::Caption(CaptionCommand::Add(add)) = command else {
            panic!("expected an add_captions kernel command");
        };
        assert_eq!(add.from, Some(5.0));
        let CueSource::Text { format, offset, .. } = add.source else {
            panic!("expected imported caption text");
        };
        assert_eq!(offset, 5.0);
        assert_eq!(format, pm_kernel::commands::captions::CaptionFormat::Srt);
    }
}
