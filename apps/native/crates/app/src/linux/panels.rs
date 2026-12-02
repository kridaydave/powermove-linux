//! Mount the authored panel bundles in the shared dock host.
use super::{Editor, engine, panel_view::PanelView};
use gpui::{prelude::*, *};
use pm_builtins::{Builtins, PlatformRequest};
use pm_design::Tokens;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        Arc,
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
    windows: BTreeMap<&'static str, AnyWindowHandle>,
    pub host: Option<std::rc::Rc<std::cell::RefCell<pm_shell::Host>>>,
    project_grid: bool,
    settings_sidebar: Value,
    export: Option<Arc<AtomicBool>>,
    destination: Option<(String, PathBuf)>,
}

pub(super) struct Mounted {
    runtime: Arc<Builtins>,
    views: BTreeMap<String, Entity<PanelView>>,
    _wake: Task<()>,
    publish: async_channel::Sender<PanelUpdate>,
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
}

async fn publish(runtime: Arc<Builtins>, requests: async_channel::Receiver<PanelUpdate>) {
    let probes = pm_builtins::delivery::MediaProbes::default();
    while let Ok(update) = requests.recv().await {
        runtime.update_facts(json!({
            "time": update.time, "playhead": update.time, "playing": update.playing,
            "looping": update.looping, "stage": update.stage,
            "frameLoading": update.frame_loading, "frameFailed": update.frame_failed,
        }));
        if let Some(media) = update.media {
            let originals = &media.paths.paths;
            let result = pm_builtins::delivery::observe_media(
                &update.published.project,
                &update.published.snapshot,
                originals,
                &BTreeMap::new(),
                &probes,
            );
            match result {
                Ok(observed) => runtime.update_media(originals.clone(), observed),
                Err(error) => eprintln!("Project media: {error}"),
            }
        }
        for (id, ticket) in runtime.publish() {
            if let Ok(ticket) = ticket
                && let Err(error) = ticket.await
                && error != pm_runtime_v8::Error::Superseded
            {
                eprintln!("Panel {id} publish: {error}");
            }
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
        let (send, updates) = async_channel::bounded(1);
        let publisher = cx.background_spawn(publish(runtime.clone(), updates));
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
            self.panels.destination = None;
            self.panels.project = Some(mounted);
            self.publish_panels();
        } else {
            self.panels.application = Some(mounted);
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
        let _ = panels.publish.force_send(PanelUpdate {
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
        });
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
            "export.estimate" | "export.queue.list" | "export.reveal" => Ok(Value::Null),
            "export.begin" | "export.retry" | "export.destination.choose" => {
                self.choose_panel_export(
                    runtime.clone(),
                    &request.input,
                    request.operation != "export.destination.choose",
                    cx,
                );
                Ok(Value::Null)
            }
            "export.cancel" => {
                if let Some(cancel) = &self.panels.export {
                    cancel.store(true, Ordering::Release);
                }
                Ok(Value::Null)
            }
            "export.showInFinder" => {
                if let Some(path) = request.input["path"].as_str() {
                    cx.reveal_path(Path::new(path));
                }
                Ok(Value::Null)
            }
            "export.dismiss" => {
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

    fn choose_panel_export(
        &mut self,
        runtime: Arc<Builtins>,
        value: &Value,
        render: bool,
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
        // Sequence destinations need a folder chooser and a reservation over
        // every frame. The embedded sheet can still plan them.
        if value["format"] == "png"
            || options.opaque.get("includeExtensions") == Some(&Value::Bool(true))
        {
            let _ = runtime.observe_export_destination(Value::Null);
            let _ = runtime.observe_export(json!({
                "phase":"failed",
                "message":"This export requires a desktop service unavailable in the Linux workspace",
            }));
            return;
        }
        let extension = options.format.extension();
        let name = published
            .snapshot
            .root()
            .and_then(|root| root.get("name"))
            .and_then(|name| name.to_value().as_str().map(str::to_owned))
            .unwrap_or_else(|| "Export".into())
            .replace(['/', '\0'], "_");
        let time = self.time;
        let fonts = self.fonts.sibling();
        let retained = self
            .media
            .clone()
            .filter(|media| media.matches(&published.media));
        let saved = self
            .panels
            .destination
            .as_ref()
            .filter(|(ext, _)| render && ext == extension)
            .map(|(_, path)| path.clone());
        let directory = published
            .path
            .as_deref()
            .and_then(Path::parent)
            .or_else(|| {
                self.panels
                    .destination
                    .as_ref()
                    .and_then(|(_, path)| path.parent())
            })
            .map(Path::to_owned)
            .unwrap_or_else(|| self.profile.clone());
        let prompt = saved
            .is_none()
            .then(|| cx.prompt_for_new_path(&directory, Some(&format!("{name}.{extension}"))));
        self.pause();
        self.busy = true;
        let cancel = Arc::new(AtomicBool::new(false));
        self.panels.export = Some(cancel.clone());
        cx.notify();
        let project = published.project.clone();
        cx.spawn(async move |editor, cx| {
            let chosen = match prompt {
                Some(prompt) => prompt.await.map_err(|error| error.to_string())
                    .and_then(|result| result.map_err(|error| error.to_string())),
                None => Ok(saved),
            };
            let path = chosen.as_ref().ok().and_then(|path| path.clone())
                .map(|mut path| {
                    if !path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case(extension)) {
                        let mut name = path.file_name().unwrap_or_default().to_owned();
                        name.push(format!(".{extension}"));
                        path.set_file_name(name);
                    }
                    path
                });
            let _ = runtime.observe_export_destination(if let Some(path) = &path {
                json!({"path":path, "label":path.file_name().and_then(|n| n.to_str()).unwrap_or_default()})
            } else {
                Value::Null
            });
            if let Some(path) = &path {
                let active = editor.update(cx, |editor, _| {
                    if editor.published.as_ref().is_some_and(|p| p.project == project) {
                        editor.panels.destination = Some((extension.into(), path.clone()));
                    }
                });
                if active.is_err() {
                    return;
                }
            }
            let outcome = if let Some(path) = path.filter(|_| render) {
                let _ = runtime.observe_export(json!({"phase":"preparing"}));
                let updates = runtime.clone();
                let flag = cancel.clone();
                let work = cx.background_executor().spawn(async move {
                    use anyhow::{Context as _, Error};
                    let media = match retained {
                        Some(media) => media,
                        None => Arc::new(engine::Media::resolve(&published.snapshot, published.media.clone())?),
                    };
                    let settings = pm_builtins::delivery::plan(&published.snapshot, &options, time)
                        .map_err(Error::msg)?.settings;
                    let Some(settings) = settings else {
                        let originals = &media.paths.paths;
                        return pm_builtins::delivery::portable(&published.snapshot, originals, &path, false, &flag)
                            .map_err(Error::msg);
                    };
                    let started = Instant::now();
                    let mut updated = None::<Instant>;
                    engine::render_delivery(
                        published.snapshot.clone(), &media.paths, path, settings, fonts, &flag,
                        &mut |p| {
                            let now = Instant::now();
                            if updated.is_some_and(|last| now - last < Duration::from_millis(150)) {
                                return;
                            }
                            updated = Some(now);
                            let _ = updates.observe_export(json!({
                                "phase":"rendering", "frame":p.frames_done,
                                "total":p.frames, "elapsed":started.elapsed().as_secs_f64(),
                            }));
                        },
                    ).context("Export failed")
                });
                match work.await {
                    Ok(path) => json!({"phase":"done","path":path}),
                    Err(_) if cancel.load(Ordering::Acquire) => json!({"phase":"cancelled"}),
                    Err(error) => json!({"phase":"failed","message":format!("{error:#}")}),
                }
            } else if let Err(message) = chosen {
                json!({"phase":"failed","message":message})
            } else {
                json!({"phase":"idle"})
            };
            if render || outcome["phase"] == "failed" {
                let _ = runtime.observe_export(outcome);
            }
            let _ = editor.update(cx, |editor, cx| {
                editor.busy = false;
                editor.panels.export = None;
                cx.notify();
            });
        }).detach();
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
            pm_panel_media::Effect::Import { .. } => self.pick(super::Pick::Media, cx),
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
        window: &mut Window,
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
            parent: Some(window.window_handle()),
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
