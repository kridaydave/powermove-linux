//! Mount the authored panel bundles in the shared dock host.
use super::{Editor, engine, export::{ActiveExport, ExportDestination, ExportRetry}, panel_view::PanelView};
use gpui::{prelude::*, *};
use pm_builtins::{Builtins, PlatformRequest};
use pm_design::Tokens;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

pub(super) const PROJECT_PANELS: &[&str] = &[
    "assets",
    "inspector",
    "layer-effects",
    "fxbrowser",
    "viewer",
    "export",
];
const APPLICATION_PANELS: &[&str] = &["settings", "agent"];

#[derive(Default)]
pub(super) struct Panels {
    pub application: Option<Mounted>,
    pub project: Option<Mounted>,
    pub(super) windows: BTreeMap<&'static str, AnyWindowHandle>,
    pub host: Option<std::rc::Rc<std::cell::RefCell<pm_shell::Host>>>,
    project_grid: bool,
    settings_sidebar: Value,
    pub(super) export: Option<ActiveExport>,
    pub(super) export_busy: bool,
    pub(super) export_starting: bool,
    pub(super) export_destinations: BTreeMap<(u64, String), ExportDestination>,
    pub(super) export_retry: Option<ExportRetry>,
    pub(super) export_completed: Option<PathBuf>,
    pub(super) queue_runtime: QueueRuntime,
    ready: bool,
}

#[derive(Clone, Default)]
pub(super) struct QueueRuntime(Arc<Mutex<Option<Arc<Builtins>>>>);

impl QueueRuntime {
    fn mount(&self, runtime: &Arc<Builtins>) {
        *self.0.lock().unwrap() = Some(runtime.clone());
    }

    pub(super) fn publish(&self, queue: &crate::render_queue::Queue) {
        let runtime = self.0.lock().unwrap().clone();
        if let Some(runtime) = runtime {
            let _ = runtime.observe_render_queue(queue.projection());
        }
    }
}

pub(super) struct Mounted {
    pub(super) runtime: Arc<Builtins>,
    views: BTreeMap<String, Entity<PanelView>>,
    _wake: Task<()>,
    publish: async_channel::Sender<PanelEvent>,
    _publisher: Task<()>,
}

struct PanelUpdate {
    published: Arc<super::Published>,
    time: f64,
    playing: bool,
    looping: bool,
    stage: [f32; 2],
    frame_loading: bool,
    frame_failed: bool,
    media: Option<Arc<engine::Media>>,
    profile: PathBuf,
}

struct DroppedImport {
    kept: Vec<PathBuf>,
    files: Vec<PathBuf>,
    sequence: Option<Vec<PathBuf>>,
}

/// A small Linux version of the drop planner: folders keep their structure
/// for Project-panel drops, their media expands for timeline/viewer drops,
/// and a complete numbered image run becomes one sequence unless Option/Alt
/// asks for the files to stay apart.
fn plan_dropped_import(paths: Vec<PathBuf>, alt: bool) -> DroppedImport {
    let (folders, files): (Vec<_>, Vec<_>) = paths.into_iter().partition(|path| path.is_dir());
    let mut plan = DroppedImport {
        kept: vec![],
        files,
        sequence: None,
    };
    for folder in folders {
        let frames = pm_builtins::media_import::expand(vec![folder.clone()]);
        let importable: Vec<_> = frames
            .iter()
            .filter(|path| {
                path.is_file() && pm_builtins::media_import::classify(path).is_some()
            })
            .cloned()
            .collect();
        let candidates = sequence_candidates(&importable);
        if !alt
            && plan.sequence.is_none()
            && candidates.len() >= 2
            && candidates.len() == importable.len()
            && let Some(sequence) = valid_sequence(&candidates)
        {
            plan.sequence = Some(sequence_frames(&sequence));
        } else {
            plan.kept.push(folder);
        }
    }
    let candidates = sequence_candidates(&plan.files);
    if !alt
        && plan.sequence.is_none()
        && candidates.len() >= 2
        && let Some(sequence) = valid_sequence(&candidates)
    {
        let frames = sequence_frames(&sequence);
        plan.sequence = Some(frames.clone());
        plan.files.retain(|path| !frames.contains(path));
    }
    plan
}

fn valid_sequence(paths: &[PathBuf]) -> Option<pm_media::image::sequence::ImageSequence> {
    use pm_media::image::sequence::{ImageSequence, Manifest};
    let parent = paths.first()?.parent()?;
    if !paths.iter().all(|path| path.parent() == Some(parent)) {
        return None;
    }
    let sequence = ImageSequence::from_paths(paths).ok()?;
    Manifest::of(&sequence, pm_time::Rate::new(30, 1).ok()?).ok()?;
    Some(sequence)
}

fn sequence_candidates(paths: &[PathBuf]) -> Vec<PathBuf> {
    paths
        .iter()
        .filter(|path| {
            path.is_file()
                && pm_builtins::media_import::classify(path).is_some_and(|(kind, _)| {
                    kind == "image" && !pm_builtins::media_import::is_svg_path(path)
                })
        })
        .cloned()
        .collect()
}

fn sequence_frames(sequence: &pm_media::image::sequence::ImageSequence) -> Vec<PathBuf> {
    sequence
        .frames
        .iter()
        .map(|(_, path)| path.clone())
        .collect()
}

fn linux_ffmpeg() -> Option<PathBuf> {
    std::env::var_os("POWERMOVE_FFMPEG")
        .map(PathBuf::from)
        .filter(|path| path.is_file())
        .or_else(|| {
            std::env::var_os("PM_FFMPEG_DIR")
                .map(|dir| PathBuf::from(dir).join("bin/ffmpeg"))
                .filter(|path| path.is_file())
        })
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(|dir| dir.join("ffmpeg")))
                .filter(|path| path.is_file())
        })
        .or_else(|| PathBuf::from("/usr/bin/ffmpeg").is_file().then(|| PathBuf::from("/usr/bin/ffmpeg")))
}

struct PosterJob {
    generation: u64,
    item: crate::media_thumbs::Item,
    dir: PathBuf,
    ffmpeg: Option<PathBuf>,
}

struct PosterDone {
    generation: u64,
    asset: String,
    made: Option<(String, PathBuf)>,
}

enum PanelEvent {
    Update(PanelUpdate),
    Poster(PosterDone),
}

struct MediaPublication {
    generation: u64,
    stamp: pm_panel_media::Stamp,
    originals: BTreeMap<String, PathBuf>,
    observed: pm_panel_media::readiness::ObservedRuntime,
    thumbnails: PathBuf,
    ffmpeg: Option<PathBuf>,
}

fn poster_workers(events: async_channel::Sender<PanelEvent>) -> async_channel::Sender<PosterJob> {
    let (jobs, pending) = async_channel::bounded::<PosterJob>(64);
    for worker in 0..crate::media_thumbs::AT_ONCE {
        let pending = pending.clone();
        let events = events.clone();
        let spawn = std::thread::Builder::new()
            .name(format!("panel poster {worker}"))
            .spawn(move || {
                while let Ok(job) = pending.recv_blocking() {
                    let made = crate::media_thumbs::make(&job.dir, &job.item, job.ffmpeg.as_deref());
                    if events
                        .force_send(PanelEvent::Poster(PosterDone {
                            generation: job.generation,
                            asset: job.item.asset,
                            made,
                        }))
                        .is_err()
                    {
                        break;
                    }
                }
            });
        if let Err(error) = spawn {
            eprintln!("Panel poster worker {worker}: {error}");
        }
    }
    jobs
}

fn poster_list(posters: &BTreeMap<String, String>) -> Vec<(String, String)> {
    posters
        .iter()
        .map(|(asset, key)| (asset.clone(), key.clone()))
        .collect()
}

fn finish_poster(
    runtime: &Builtins,
    media: &mut Option<MediaPublication>,
    posters: &mut BTreeMap<String, String>,
    done: PosterDone,
) -> bool {
    let Some(media) = media.as_ref() else {
        return false;
    };
    if media.generation != done.generation {
        return false;
    }
    if let Some((key, file)) = done.made {
        crate::media_thumbs::register(&key, file);
        posters.insert(done.asset, key);
    }
    runtime.update_media(
        media.originals.clone(),
        media
            .observed
            .clone()
            .with_posters(media.stamp.clone(), poster_list(posters)),
    );
    true
}

fn pump_poster_jobs(
    jobs: &async_channel::Sender<PosterJob>,
    generation: u64,
    thumbnails: &Path,
    ffmpeg: &Option<PathBuf>,
    waiting: &mut VecDeque<crate::media_thumbs::Item>,
    queued: &mut HashSet<String>,
) {
    while let Some(item) = waiting.pop_front() {
        let asset = item.asset.clone();
        match jobs.try_send(PosterJob {
            generation,
            item,
            dir: thumbnails.to_owned(),
            ffmpeg: ffmpeg.clone(),
        }) {
            Ok(()) => {
                queued.insert(asset);
            }
            Err(error) => {
                waiting.push_front(error.into_inner().item);
                break;
            }
        }
    }
}

fn queue_posters(
    jobs: &async_channel::Sender<PosterJob>,
    update: &PanelUpdate,
    originals: &BTreeMap<String, PathBuf>,
    generation: u64,
    posters: &mut BTreeMap<String, String>,
    waiting: &mut VecDeque<crate::media_thumbs::Item>,
    queued: &mut HashSet<String>,
) {
    let Some(assets) = update
        .published
        .snapshot
        .root()
        .and_then(|root| root.get("assets"))
        .map(|assets| assets.kind())
    else {
        return;
    };
    let pm_model::doc::NodeKind::Object(assets) = assets else {
        return;
    };
    let ffmpeg = linux_ffmpeg();
    let thumbnails = update.profile.join("media-cache/media-thumbnails");
    let mut items = Vec::new();
    for (id, record) in assets.iter() {
        let Some(id) = id.as_str() else { continue };
        if posters.contains_key(id) || queued.contains(id) {
            continue;
        }
        let Some(path) = originals.get(id).cloned() else {
            continue;
        };
        let Some(item) = crate::media_thumbs::item_of(id, record, path) else {
            continue;
        };
        if let Some((key, file)) = crate::media_thumbs::cached(&thumbnails, &item) {
            crate::media_thumbs::register(&key, file);
            posters.insert(id.to_owned(), key);
        } else {
            items.push(item);
        }
    }
    *waiting = items.into();
    pump_poster_jobs(jobs, generation, &thumbnails, &ffmpeg, waiting, queued);
}

async fn publish_now(runtime: &Builtins) {
    for (id, ticket) in runtime.publish() {
        if let Ok(ticket) = ticket
            && let Err(error) = ticket.await
            && error != pm_runtime_v8::Error::Superseded
        {
            eprintln!("Panel {id} publish: {error}");
        }
    }
}

async fn publish(
    runtime: Arc<Builtins>,
    requests: async_channel::Receiver<PanelEvent>,
    events: async_channel::Sender<PanelEvent>,
) {
    let probes = pm_builtins::delivery::MediaProbes::default();
    let poster_jobs = poster_workers(events);
    let mut media_publication = None;
    let mut posters = BTreeMap::new();
    let mut waiting = VecDeque::new();
    let mut queued = HashSet::new();
    let mut document = None;
    let mut generation = 0u64;
    while let Ok(event) = requests.recv().await {
        let publish = match event {
            PanelEvent::Update(update) => {
                runtime.update_facts(json!({
                    "time": update.time, "playhead": update.time, "playing": update.playing,
                    "looping": update.looping, "stage": update.stage,
                    "frameLoading": update.frame_loading, "frameFailed": update.frame_failed,
                }));
                if let Some(media) = update.media.clone() {
                    let stamp = pm_panel_media::Stamp {
                        project: update.published.project.clone(),
                        document: update.published.snapshot.doc_id,
                        revision: update.published.revision(),
                    };
                    let this_document = (stamp.project.clone(), stamp.document);
                    if document.as_ref() != Some(&this_document) {
                        generation += 1;
                        document = Some(this_document);
                        media_publication = None;
                        posters.clear();
                        waiting.clear();
                        queued.clear();
                    }
                    let originals = &media.paths.paths;
                    queue_posters(
                        &poster_jobs,
                        &update,
                        originals,
                        generation,
                        &mut posters,
                        &mut waiting,
                        &mut queued,
                    );
                    let result = pm_builtins::delivery::observe_media(
                        &stamp.project,
                        &update.published.snapshot,
                        originals,
                        &BTreeMap::new(),
                        &probes,
                    );
                    match result {
                        Ok(observed) => {
                            media_publication = Some(MediaPublication {
                                generation,
                                stamp: stamp.clone(),
                                originals: originals.clone(),
                                observed: observed.clone(),
                                thumbnails: update.profile.join("media-cache/media-thumbnails"),
                                ffmpeg: linux_ffmpeg(),
                            });
                            runtime.update_media(
                                originals.clone(),
                                observed.with_posters(stamp, poster_list(&posters)),
                            );
                        }
                        Err(error) => eprintln!("Project media: {error}"),
                    }
                }
                true
            }
            PanelEvent::Poster(done) => {
                let finished = finish_poster(&runtime, &mut media_publication, &mut posters, done);
                if finished && let Some(media) = media_publication.as_ref() {
                    pump_poster_jobs(
                        &poster_jobs,
                        media.generation,
                        &media.thumbnails,
                        &media.ffmpeg,
                        &mut waiting,
                        &mut queued,
                    );
                }
                finished
            }
        };
        if publish {
            publish_now(&runtime).await;
        }
    }
}

impl Editor {
    pub(super) fn mount_panels(&mut self, project: bool, cx: &mut Context<Self>) {
        let Some(tokens) = self.panel_tokens() else {
            return;
        };
        let (wake, pending) = async_channel::bounded(1);
        let ids = if project {
            PROJECT_PANELS
        } else {
            APPLICATION_PANELS
        };
        let signal = {
            let wake = wake.clone();
            move || {
                let _ = wake.try_send(());
            }
        };
        let runtime = if project {
            let Some(published) = &self.published else {
                return;
            };
            Builtins::new(self.kernel.clone(), &published.project, signal)
        } else {
            Builtins::application(self.kernel.clone(), signal, None)
        };
        let mut runtime = match runtime {
            Ok(runtime) => runtime,
            Err(error) => {
                self.message(format!("Could not start panels: {error}"), cx);
                return;
            }
        };
        let (environment, open) = super::agents::environment(self.profile.clone());
        runtime.set_agent_environment(environment, open);
        for &id in ids {
            match runtime.mount(id) {
                Ok(ticket) => cx
                    .spawn(async move |_, _| {
                        if let Err(error) = ticket.await {
                            eprintln!("Panel {id} mount: {error}");
                        }
                    })
                    .detach(),
                Err(error) => eprintln!("Panel {id} mount: {error}"),
            }
        }
        let runtime = Arc::new(runtime);
        if project {
            self.panels.queue_runtime.mount(&runtime);
        }
        let task = cx.spawn({
            let runtime = runtime.clone();
            async move |editor, cx| {
                while pending.recv().await.is_ok() {
                    if editor
                        .update(cx, |editor, cx| {
                            editor.drain_panels(project, &runtime, &tokens, cx);
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            }
        });
        let (send, updates) = async_channel::bounded(256);
        let publisher = cx.background_spawn(publish(runtime.clone(), updates, send.clone()));
        let mounted = Mounted {
            runtime,
            views: BTreeMap::new(),
            _wake: task,
            publish: send,
            _publisher: publisher,
        };
        if project {
            if let Some(handle) = self.panels.windows.remove("export") {
                let _ = handle.update(cx, |_, window, _| window.remove_window());
            }
            self.panels.export_destinations.clear();
            self.panels.project = Some(mounted);
            self.publish_panels();
            self.publish_render_queue();
        } else {
            self.panels.application = Some(mounted);
        }
        if !self.panels.ready {
            self.panels.ready = true;
            if let Some(host) = &self.panels.host {
                host.borrow().send_command("panels:ready", vec![]);
            }
        }
    }

    fn panel_tokens(&self) -> Option<Tokens> {
        let host = self.panels.host.as_ref()?;
        Some(host.borrow().tokens().clone())
    }

    pub(super) fn panel_view(&self, id: &str) -> Option<Entity<PanelView>> {
        let panels = if APPLICATION_PANELS.contains(&id) {
            self.panels.application.as_ref()
        } else {
            self.panels.project.as_ref()
        };
        panels?.views.get(id).cloned()
    }

    pub(super) fn publish_panels(&self) {
        let (Some(panels), Some(published)) = (&self.panels.project, &self.published) else {
            return;
        };
        let _ = panels.publish.force_send(PanelEvent::Update(PanelUpdate {
            published: published.clone(),
            time: self.time,
            playing: self.playing.is_some(),
            looping: self.looping,
            stage: [
                self.viewer.stage.size.width.into(),
                self.viewer.stage.size.height.into(),
            ],
            frame_loading: self.picture.is_none() && self.preview_error.is_none(),
            frame_failed: self.picture.is_none() && self.preview_error.is_some(),
            media: self
                .media
                .clone()
                .filter(|media| media.matches(&published.media)),
            profile: self.profile.clone(),
        }));
    }

    fn drain_panels(
        &mut self,
        project: bool,
        runtime: &Arc<Builtins>,
        tokens: &Tokens,
        cx: &mut Context<Self>,
    ) {
        let mounted = if project {
            &mut self.panels.project
        } else {
            &mut self.panels.application
        };
        let Some(mounted) = mounted
            .as_mut()
            .filter(|m| Arc::ptr_eq(runtime, &m.runtime))
        else {
            return;
        };
        if project {
            let runtime = runtime.clone();
            cx.background_spawn(async move {
                if let Some(Ok(ticket)) = runtime.publish_finished_checks() {
                    let _ = ticket.await;
                }
            })
            .detach();
        }
        let mut changed = false;
        for publication in runtime.take_publications() {
            let id = publication.panel.clone();
            if let Some(view) = mounted.views.get(&id) {
                view.update(cx, |view, cx| view.install(publication, cx));
            } else {
                let split_header = matches!(
                    id.as_str(),
                    "inspector" | "layer-effects" | "fxbrowser" | "viewer"
                );
                let view = cx.new(|_| {
                    let mut view =
                        PanelView::new(runtime.clone(), publication, tokens.clone(), split_header);
                    if id == "viewer" {
                        view.viewer = self.viewer.canvas.clone().zip(self.viewer.clock.clone());
                    }
                    view
                });
                mounted.views.insert(id, view);
            }
            changed = true;
        }
        for error in runtime.take_errors() {
            #[cfg(debug_assertions)]
            if let Some(trace) = cx.try_global::<super::acceptance::DispatchTrace>() {
                trace.panel_errors.borrow_mut().push(error.clone());
            }
            eprintln!("Panel runtime: {error}");
        }
        for request in runtime.take_platform_requests() {
            if runtime.is_panel_generation(&request.panel, request.generation) {
                self.panel_request(runtime, request, cx);
            }
        }
        if changed {
            cx.notify();
        }
    }

    fn panel_request(
        &mut self,
        runtime: &Arc<Builtins>,
        request: PlatformRequest,
        cx: &mut Context<Self>,
    ) {
        let result = match request.operation.as_str() {
            "settings.present" | "settings.title" => Ok(Value::Null),
            "settings.close" => {
                if let Some(handle) = self.panels.windows.remove("settings") {
                    let _ = handle.update(cx, |_, window, _| window.remove_window());
                }
                Ok(Value::Null)
            }
            "settings.sidebar" => {
                self.panels.settings_sidebar = request.input;
                cx.notify();
                Ok(Value::Null)
            }
            "settings.scroll" => {
                if let Some(view) = self.panel_view("settings") {
                    view.update(cx, |view, cx| view.scroll_to_start(cx));
                }
                Ok(Value::Null)
            }
            "project.view" => {
                if let Some(view) = request.input["view"].as_str() {
                    self.panels.project_grid = view == "grid";
                }
                Ok(json!(if self.panels.project_grid {
                    "grid"
                } else {
                    "list"
                }))
            }
            "project.effect" => self.project_panel_effect(&request.input, cx),
            "command" => {
                self.panel_command(&request.input);
                Ok(Value::Null)
            }
            "viewer.action" => match request.input["kind"].as_str() {
                Some("command") => {
                    self.panel_command(&request.input);
                    Ok(Value::Null)
                }
                Some("seek") => {
                    if let Some(time) = request.input["time"].as_f64() {
                        self.seek(time, cx);
                    }
                    Ok(Value::Null)
                }
                Some("pause") => {
                    self.seek(self.time, cx);
                    Ok(Value::Null)
                }
                Some("openComposition") => {
                    if let Some(id) = request.input["id"].as_str() {
                        self.open_composition(id.into(), cx);
                    }
                    Ok(Value::Null)
                }
                _ => Err("This viewer action is unavailable on Linux".into()),
            },
            "activatePanel" => {
                if let Some(id) = request.input.as_str()
                    && let Some(host) = &self.panels.host
                {
                    host.borrow()
                        .send_command(&format!("panel:show:{id}"), vec![]);
                }
                Ok(Value::Null)
            }
            "export.estimate" => Ok(Value::Null),
            "export.queue.list" => {
                self.publish_render_queue();
                Ok(Value::Null)
            }
            "export.reveal" => {
                if self.panel_view("export").is_some() {
                    self.open_panel_window("export", None, cx);
                }
                Ok(Value::Null)
            }
            "export.destination.choose" => {
                self.choose_export_destination(runtime.clone(), &request.input, cx);
                Ok(Value::Null)
            }
            "export.begin" => {
                self.begin_export(runtime.clone(), Some(request.input.clone()), false, false, cx);
                Ok(Value::Null)
            }
            "export.retry" | "export.without" => {
                self.begin_export(runtime.clone(), None, false, true, cx);
                Ok(Value::Null)
            }
            "export.queue.add" => {
                let input = if request.input["options"].is_object() {
                    request.input["options"].clone()
                } else {
                    request.input.clone()
                };
                self.begin_export(runtime.clone(), Some(input), true, false, cx);
                Ok(Value::Null)
            }
            "export.queue.render" => {
                self.render_pending_exports(runtime.clone(), cx);
                Ok(Value::Null)
            }
            "export.queue.action" => {
                self.export_queue_action(runtime.clone(), request.id, request.input.clone(), cx);
                return;
            }
            "export.queue.finder" => {
                self.reveal_queue_export(request.input.clone(), cx);
                Ok(Value::Null)
            }
            "export.cancel" => {
                if let Some(active) = &self.panels.export {
                    active.cancel.store(true, Ordering::Release);
                }
                Ok(Value::Null)
            }
            "export.showInFinder" => {
                if let Some(path) = self.panels.export_completed.clone() {
                    cx.reveal_path(&path);
                }
                Ok(Value::Null)
            }
            "export.dismiss" => {
                self.set_export_retry(None);
                if let Some(handle) = self.panels.windows.remove("export") {
                    let _ = handle.update(cx, |_, window, _| window.remove_window());
                }
                Ok(Value::Null)
            }
            operation => Err(format!("{operation} is unavailable in the Linux workspace")),
        };
        runtime.platform_reply(request.id, result);
    }

    fn panel_command(&self, value: &Value) {
        if let Some(name) = value["name"].as_str()
            && let Some(host) = &self.panels.host
        {
            host.borrow()
                .send_command(name, value["args"].as_array().cloned().unwrap_or_default());
        }
    }

    pub(super) fn effect_visible(&self, layer: &str, effect: &str) -> Option<bool> {
        self.panels
            .project
            .as_ref()?
            .runtime
            .viewer_effect_visible(layer, effect)
    }

    pub(super) fn place_project_drag(
        &mut self,
        time: f64,
        index: Option<usize>,
        as_image: bool,
        cx: &mut Context<Self>,
    ) {
        let (Some(mounted), Some(published)) = (&self.panels.project, self.published.clone())
        else {
            return;
        };
        let runtime = mounted.runtime.clone();
        let document = published.snapshot.doc_id;
        let revision = published.revision();
        let comp = published.snapshot.open_comp();
        let work = cx.background_spawn(async move {
            let drag = runtime.project_drag()?;
            let (assets, compositions) = match drag.primary {
                pm_panel_media::ItemId::Composition(id) => (vec![], vec![id]),
                _ => (drag.assets, vec![]),
            };
            let svg = pm_builtins::media_import::SvgPlacement {
                mode: if as_image {
                    pm_builtins::svg_import::SvgMode::Image
                } else {
                    pm_builtins::svg_import::SvgMode::Editable
                },
                ..Default::default()
            };
            Some(pm_builtins::media_import::place_items_with_svg(
                &published,
                &assets,
                &compositions,
                time,
                index,
                None,
                svg,
            ))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |editor, cx| {
                if let Some(view) = editor.panel_view(pm_builtins::PROJECT_PANEL) {
                    view.update(cx, |view, cx| view.end_drag(cx));
                }
                let Some(published) = editor.published.as_ref().filter(|p| {
                    p.snapshot.doc_id == document
                        && p.snapshot.open_comp() == comp
                        && p.revision() == revision
                }) else {
                    return;
                };
                match result {
                    Some(Ok((layers, commands, _))) if !commands.is_empty() => editor.submit(
                        super::project::transaction(published, "Place Project Media", commands),
                        layers.into_iter().next(),
                        cx,
                    ),
                    Some(Err(error)) => editor.message(error, cx),
                    _ => {}
                }
            });
        })
        .detach();
    }

    pub(super) fn drop_timeline_effect(
        &mut self,
        drop: crate::timeline_surface::EffectDrop,
        cx: &mut Context<Self>,
    ) {
        let (Some(mounted), Some(published)) = (&self.panels.project, self.published.clone())
        else {
            return;
        };
        let Some(layer) = drop
            .layer
            .or_else(|| published.selection.layers().first().cloned())
        else {
            return;
        };
        let time = drop.at.unwrap_or(self.time);
        let label = format!("Add {}", drop.label);
        let runtime = mounted.runtime.clone();
        let work = cx.background_spawn({
            let layer = layer.clone();
            async move { runtime.effect_commands(&drop.panel, &layer, &drop.definition, time) }
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |editor, cx| {
                if !editor.published.as_ref().is_some_and(|current| {
                    current.snapshot.doc_id == published.snapshot.doc_id
                        && current.snapshot.open_comp() == published.snapshot.open_comp()
                        && current.revision() == published.revision()
                }) {
                    return;
                }
                match result {
                    Ok(commands) => editor.submit(
                        super::project::transaction(&published, &label, commands),
                        Some(layer),
                        cx,
                    ),
                    Err(message) => editor.message(message, cx),
                }
            });
        })
        .detach();
    }

    /// Import dropped or chosen media through the same catalog importer the
    /// panels use on macOS: several files together, SVG placement, recursive
    /// folders and media already known to the project. The importer blocks,
    /// so the whole batch runs on a worker.
    pub(super) fn import_files(
        &mut self,
        paths: Vec<PathBuf>,
        place: Option<(f64, Option<usize>)>,
        folder: Option<String>,
        alt: bool,
        svg: pm_builtins::media_import::SvgPlacement,
        cx: &mut Context<Self>,
    ) {
        let (Some(mounted), Some(published)) = (&self.panels.project, self.published.clone())
        else {
            self.message("Open a project before importing media", cx);
            return;
        };
        if self.busy || paths.is_empty() {
            return;
        }
        let runtime = mounted.runtime.clone();
        self.pause();
        self.busy = true;
        self.message("Importing media…", cx);
        let document = published.snapshot.doc_id;
        let profile = self.profile.clone();
        let originals = self
            .media
            .clone()
            .filter(|media| media.matches(&published.media))
            .map(|media| media.paths.paths.clone())
            .unwrap_or_default();
        let fps = published
            .snapshot
            .root()
            .and_then(|root| root.get("fps"))
            .and_then(|fps| fps.to_value().as_f64())
            .filter(|fps| fps.is_finite() && *fps > 0.)
            .unwrap_or(30.);
        let cancel = Arc::new(AtomicBool::new(false));
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let plan = plan_dropped_import(paths, alt);
                    let mut requests = Vec::new();
                    if !plan.kept.is_empty() {
                        requests.push(pm_builtins::media_import::ImportRequest {
                            paths: plan.kept,
                            folder: folder.clone(),
                            keep_folders: true,
                            originals: originals.clone(),
                            ..Default::default()
                        });
                    }
                    if !plan.files.is_empty() {
                        requests.push(pm_builtins::media_import::ImportRequest {
                            paths: plan.files,
                            folder: folder.clone(),
                            place_at: place.map(|(at, _)| at),
                            place_index: place.and_then(|(_, index)| index),
                            originals: originals.clone(),
                            svg,
                            ..Default::default()
                        });
                    }
                    if let Some(frames) = plan.sequence {
                        requests.push(pm_builtins::media_import::ImportRequest {
                            paths: frames,
                            folder,
                            place_at: place.map(|(at, _)| at),
                            place_index: place.and_then(|(_, index)| index),
                            sequence: Some(pm_builtins::media_import::SequenceImport {
                                fps,
                                ..Default::default()
                            }),
                            originals,
                            svg,
                            ..Default::default()
                        });
                    }
                    let mut summaries = Vec::new();
                    for request in requests {
                        match runtime.import_media(document, &profile, request, &cancel) {
                            Ok(outcome) => {
                                if !outcome.summary().is_empty() {
                                    summaries.push(outcome.summary());
                                }
                            }
                            Err(error) => return Err(error),
                        }
                    }
                    Ok(summaries.join(" · "))
                })
                .await;
            let _ = this.update(cx, |editor, cx| {
                editor.busy = false;
                match result {
                    Ok(summary) => editor.message(summary, cx),
                    Err(error) => editor.message(error, cx),
                }
                editor.refresh(cx);
            });
        })
        .detach();
    }

    fn project_panel_effect(
        &mut self,
        value: &Value,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        let request: pm_panel_media::HostRequest =
            serde_json::from_value(value.clone()).map_err(|error| error.to_string())?;
        if !self.published.as_ref().is_some_and(|p| {
            p.project == request.owner.project
                && p.snapshot.doc_id == request.owner.document
                && p.revision() == request.owner.revision
        }) {
            return Err("Project panel action belongs to an earlier publication".into());
        }
        match request.effect {
            pm_panel_media::Effect::Import {
                files,
                folder,
                as_folder,
            } => {
                if files.is_empty() {
                    self.pick(super::Pick::Media, cx)
                } else {
                    self.import_files(
                        files.into_iter().map(PathBuf::from).collect(),
                        None,
                        folder,
                        as_folder,
                        pm_builtins::media_import::SvgPlacement::default(),
                        cx,
                    )
                }
            }
            pm_panel_media::Effect::Focus(_) | pm_panel_media::Effect::ClearPreview => {}
            _ => {
                return Err(
                    "This Project panel action is unavailable in the Linux workspace".into(),
                );
            }
        }
        Ok(Value::Null)
    }

    pub(super) fn open_panel_window(
        &mut self,
        id: &'static str,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if let Some(handle) = self.panels.windows.get(id)
            && handle.update(cx, |_, window, _| window.activate()).is_ok()
        {
            return;
        }
        let Some(tokens) = self.panel_tokens() else {
            return;
        };
        let Some(mounted) = (if APPLICATION_PANELS.contains(&id) {
            self.panels.application.as_ref()
        } else {
            self.panels.project.as_ref()
        }) else {
            return;
        };
        let title = pm_builtins::builtin_panel(id)
            .expect("built-in panel")
            .title
            .clone();
        let metrics = tokens.metrics;
        let (width, height) = match id {
            "export" => (metrics.sheet_width_wide, metrics.settings_height),
            "agent" => (metrics.agent_width, metrics.agent_height),
            _ => (
                tokens.settings.window_width,
                tokens.settings.window_default_height,
            ),
        };
        let bounds = Bounds::centered(None, size(px(width), px(height)), cx);
        let runtime = mounted.runtime.clone();
        let owner = cx.entity();
        let dialog = id == "export";
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            kind: if dialog {
                WindowKind::Dialog
            } else {
                WindowKind::Floating
            },
            parent: window.map(|window| window.window_handle()),
            window_decorations: Some(WindowDecorations::Client),
            app_id: Some(pm_shell::linux::APP_ID.into()),
            ..Default::default()
        };
        // GPUI draws the new window once inside open_window. Its root reads
        // the editor, so open it once the editor's command update has ended.
        cx.defer(move |cx| {
            let result = cx.open_window(options, |window, cx| {
                window.set_window_title(&title);
                cx.new(|cx| {
                    cx.observe(&owner, |_, _, cx| cx.notify()).detach();
                    PanelWindow {
                        id,
                        owner: owner.downgrade(),
                        tokens,
                    }
                })
            });
            owner.update(cx, |editor, cx| match result {
                Ok(handle) => {
                    editor.panels.windows.insert(id, handle.into());
                    match runtime.show(id) {
                        Ok(ticket) => cx
                            .spawn(async move |_, _| {
                                if let Err(error) = ticket.await {
                                    eprintln!("Panel {id} show: {error}");
                                }
                            })
                            .detach(),
                        Err(error) => editor.message(error.to_string(), cx),
                    }
                }
                Err(error) => editor.message(error.to_string(), cx),
            });
        });
    }
}

struct PanelWindow {
    id: &'static str,
    owner: WeakEntity<Editor>,
    tokens: Tokens,
}

impl Render for PanelWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = &self.tokens;
        let client = matches!(window.window_decorations(), Decorations::Client { .. });
        let editor = self.owner.upgrade();
        let view = editor
            .as_ref()
            .and_then(|editor| editor.read(cx).panel_view(self.id));
        let navigation = editor
            .as_ref()
            .filter(|_| self.id == "settings")
            .and_then(|editor| {
                editor.read(cx).panels.application.as_ref().map(|mounted| {
                    settings_navigation(
                        &editor.read(cx).panels.settings_sidebar,
                        mounted.runtime.clone(),
                        tokens,
                        cx,
                    )
                })
            });
        let title = pm_builtins::builtin_panel(self.id)
            .expect("built-in panel")
            .title
            .clone();
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(tokens.colors.window))
            .text_color(rgb(tokens.colors.text))
            .when(client, |root| {
                root.child(
                    div()
                        .h(px(tokens.metrics.menu_row))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .child(
                            div()
                                .h_full()
                                .flex_1()
                                .flex()
                                .items_center()
                                .px(px(tokens.space.md))
                                .on_mouse_down(MouseButton::Left, |_, window, _| {
                                    window.start_window_move()
                                })
                                .child(title),
                        )
                        .child(
                            div()
                                .id("close-panel")
                                .role(Role::Button)
                                .aria_label("Close")
                                .w(px(tokens.metrics.menu_row))
                                .flex()
                                .items_center()
                                .justify_center()
                                .hover_style(|style| style.bg(rgb(tokens.colors.hover)))
                                .on_click(|_, window, _| window.remove_window())
                                .child("×"),
                        ),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .children(navigation)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .overflow_hidden()
                            .when(self.id == "settings", |body| {
                                body.px(px(tokens.settings.page_inset))
                            })
                            .children(view),
                    ),
            )
    }
}

fn settings_navigation(
    sidebar: &Value,
    runtime: Arc<Builtins>,
    tokens: &Tokens,
    cx: &Context<PanelWindow>,
) -> impl IntoElement {
    let active = sidebar["active"].as_str();
    let inset = tokens.settings.sidebar_inset;
    div()
        .id("settings-sections")
        .role(Role::TabList)
        .w(px(tokens.settings.sidebar))
        .flex_none()
        .h_full()
        .overflow_y_scroll()
        .p(px(inset))
        .bg(rgb(tokens.colors.panel))
        .children(
            sidebar["sections"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|section| {
                    let id = section["id"].as_str()?.to_owned();
                    let title = section["title"].as_str()?.to_owned();
                    let selected = active == Some(id.as_str());
                    let runtime = runtime.clone();
                    Some(
                        div()
                            .id(SharedString::from(id.clone()))
                            .role(Role::Tab)
                            .aria_selected(selected)
                            .h(px(tokens.settings.sidebar_row))
                            .px(px(tokens.space.sm))
                            .rounded(px(tokens.radius.sm))
                            .flex()
                            .items_center()
                            .text_size(px(tokens.typography.body))
                            .when(selected, |row| row.bg(rgb(tokens.colors.selected_fill)))
                            .hover_style(|style| style.bg(rgb(tokens.colors.hover)))
                            .cursor_pointer()
                            .focusable()
                            .tab_stop(true)
                            .child(title)
                            .on_click(cx.listener(move |_, _, _, cx| {
                                if let Ok(ticket) =
                                    runtime.panel_act("settings", &json!({"select":id}))
                                {
                                    cx.spawn(async move |_, _| {
                                        let _ = ticket.await;
                                    })
                                    .detach();
                                }
                            })),
                    )
                }),
        )
}


#[cfg(test)]
mod tests {
    use super::plan_dropped_import;
    use std::path::Path;

    fn write(path: &Path) {
        std::fs::write(path, b"x").unwrap();
    }

    #[test]
    fn a_mixed_folder_stays_with_the_shared_importer() {
        let temporary = tempfile::tempdir().unwrap();
        let folder = temporary.path().join("drop");
        std::fs::create_dir(&folder).unwrap();
        write(&folder.join("frame0001.png"));
        write(&folder.join("frame0002.png"));
        write(&folder.join("clip.mp4"));

        let plan = plan_dropped_import(vec![folder.clone()], false);

        assert_eq!(plan.kept, vec![folder]);
        assert!(plan.sequence.is_none());
    }

    #[test]
    fn a_folder_whose_importable_files_are_all_frames_becomes_a_sequence() {
        let temporary = tempfile::tempdir().unwrap();
        let folder = temporary.path().join("drop");
        std::fs::create_dir(&folder).unwrap();
        write(&folder.join("frame0001.png"));
        write(&folder.join("frame0002.png"));

        let plan = plan_dropped_import(vec![folder.clone()], false);

        assert!(plan.kept.is_empty());
        assert_eq!(plan.sequence.unwrap().len(), 2);
    }

    #[test]
    fn frames_in_different_directories_stay_in_the_ordinary_import_batch() {
        let temporary = tempfile::tempdir().unwrap();
        let a = temporary.path().join("a");
        let b = temporary.path().join("b");
        std::fs::create_dir(&a).unwrap();
        std::fs::create_dir(&b).unwrap();
        let first = a.join("frame0001.png");
        let second = b.join("frame0002.png");
        write(&first);
        write(&second);

        let plan = plan_dropped_import(vec![first.clone(), second.clone()], false);

        assert_eq!(plan.files, vec![first, second]);
        assert!(plan.sequence.is_none());
    }

    #[test]
    fn inconsistently_padded_frames_stay_in_the_ordinary_import_batch() {
        let temporary = tempfile::tempdir().unwrap();
        let first = temporary.path().join("frame001.png");
        let second = temporary.path().join("frame0002.png");
        write(&first);
        write(&second);

        let plan = plan_dropped_import(vec![first.clone(), second.clone()], false);

        assert_eq!(plan.files, vec![first, second]);
        assert!(plan.sequence.is_none());
    }

    #[test]
    fn missing_frames_stay_in_the_ordinary_import_batch() {
        let temporary = tempfile::tempdir().unwrap();
        let missing = temporary.path().join("frame0001.png");
        let second = temporary.path().join("frame0002.png");
        let third = temporary.path().join("frame0003.png");
        write(&second);
        write(&third);

        let plan = plan_dropped_import(vec![missing.clone(), second.clone(), third.clone()], false);

        assert_eq!(plan.files, vec![missing]);
        assert_eq!(plan.sequence.unwrap(), vec![second, third]);
    }
}
