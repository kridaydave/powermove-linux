//! Linux project-window routing: one instance, one project per window.
use super::{Editor, audio, project, session_store, workspace};
use gpui::{
    AnyWindowHandle, App, Bounds, WeakEntity, Window, WindowBounds, WindowId, WindowOptions, px,
    size,
};
use pm_kernel::{KernelHandle, session::SessionDestination, session::SessionSource};
use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
};

#[derive(Clone)]
struct WindowEntry {
    key: u64,
    handle: AnyWindowHandle,
    editor: WeakEntity<Editor>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum QuitDecision {
    Save,
    DontSave,
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DecisionProgress {
    Waiting,
    Cancelled,
    Ready,
}

#[derive(Debug)]
struct QuitDecisionTracker {
    pending: VecDeque<u64>,
    decisions: HashMap<u64, QuitDecision>,
}

impl QuitDecisionTracker {
    fn start(keys: impl IntoIterator<Item = u64>) -> Self {
        Self {
            pending: keys.into_iter().collect(),
            decisions: HashMap::new(),
        }
    }

    fn decide(&mut self, key: u64, decision: QuitDecision) -> DecisionProgress {
        if decision == QuitDecision::Cancel {
            self.decisions.insert(key, decision);
            return DecisionProgress::Cancelled;
        }
        if self.pending.front().copied() == Some(key) {
            self.pending.pop_front();
        } else if !self.pending.iter().any(|pending| *pending == key) {
            return if self.pending.is_empty() {
                DecisionProgress::Ready
            } else {
                DecisionProgress::Waiting
            };
        } else {
            self.pending.retain(|pending| *pending != key);
        }
        self.decisions.insert(key, decision);
        if self.pending.is_empty() {
            DecisionProgress::Ready
        } else {
            DecisionProgress::Waiting
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QuitStage {
    Collecting,
    Saving,
    Closing,
}

#[derive(Debug)]
struct QuitState {
    tracker: QuitDecisionTracker,
    stage: QuitStage,
    saves: VecDeque<u64>,
    active_save: Option<u64>,
}

pub struct Router {
    kernel: KernelHandle,
    profile: PathBuf,
    fonts: pm_render::text::host::RenderFonts,
    audio: audio::Audio,
    windows: Vec<WindowEntry>,
    next_window: u64,
    quit: Option<QuitState>,
    recent: Vec<(String, String)>,
    recent_loading: bool,
}

impl gpui::Global for Router {}

impl Router {
    pub fn new(
        kernel: KernelHandle,
        profile: PathBuf,
        fonts: pm_render::text::host::RenderFonts,
        audio: audio::Audio,
    ) -> Self {
        Self {
            kernel,
            profile,
            fonts,
            audio,
            windows: Vec::new(),
            next_window: 1,
            quit: None,
            recent: Vec::new(),
            recent_loading: false,
        }
    }
}

pub fn open_initial(path: Option<PathBuf>, cx: &mut App) -> anyhow::Result<()> {
    let records = {
        let router = cx.global::<Router>();
        session_store::load(&router.profile)
    };
    let launch_id = path.as_deref().map(project::stable_file_id);
    let mut opened = false;
    if let Some(path) = path {
        opened |= open_window(Some(SessionSource::File(path)), cx).is_ok();
    }
    for record in records {
        let source = match record.project {
            session_store::StoredProject::File { path } => {
                if launch_id.as_deref() == Some(project::stable_file_id(&path).as_str()) {
                    continue;
                }
                SessionSource::File(path)
            }
            session_store::StoredProject::Library { id } => SessionSource::Library {
                profile: cx.global::<Router>().profile.clone(),
                project: id,
            },
        };
        opened |= open_window(Some(source), cx).is_ok();
    }
    if !opened {
        open_window(None, cx)?;
    }
    refresh_recents(cx);
    Ok(())
}

fn activate_handle(handle: &AnyWindowHandle, token: Option<&str>, cx: &mut App) {
    let _ = handle.update(cx, |_, window, _| {
        if token.is_some_and(|token| window.activate_with_token(token)) {
            return;
        }
        window.activate();
    });
}

fn activate_entry(entry: &WindowEntry, token: Option<&str>, cx: &mut App) {
    activate_handle(&entry.handle, token, cx);
}

pub fn activate_any(token: Option<&str>, cx: &mut App) {
    if let Some(entry) = cx
        .try_global::<Router>()
        .and_then(|router| router.windows.first().cloned())
    {
        activate_entry(&entry, token, cx);
    }
}

pub fn open_external(path: PathBuf, activation_token: Option<&str>, cx: &mut App) {
    route_open(
        None,
        SessionSource::File(project::absolute_file_path(&path)),
        activation_token,
        cx,
    );
}

pub fn open_from_editor(
    editor: &mut Editor,
    source: SessionSource,
    cx: &mut gpui::Context<Editor>,
) {
    if cx.try_global::<Router>().is_none() {
        editor.open(source, cx);
        return;
    }
    let entity = cx.entity().downgrade();
    cx.defer(move |cx| route_open(Some(entity), source, None, cx));
}

fn published_identity(published: &pm_kernel::Published) -> Option<project::ProjectIdentity> {
    published
        .session
        .as_ref()
        .map(|session| match &session.destination {
            SessionDestination::File(path) => {
                project::ProjectIdentity::File(project::stable_file_id(path))
            }
            SessionDestination::Library(id) => project::ProjectIdentity::Library(id.clone()),
        })
}

fn metadata_file_matches(metadata: &pm_model::Value, wanted: &str) -> bool {
    [
        metadata
            .get("copyOf")
            .and_then(|copy| copy.get("path"))
            .and_then(pm_model::Value::as_str),
        metadata
            .get("file")
            .and_then(|file| file.get("path"))
            .and_then(pm_model::Value::as_str),
    ]
    .into_iter()
    .flatten()
    .any(|path| project::stable_file_id(std::path::Path::new(path)) == wanted)
}

fn file_session_matches(
    session: &pm_kernel::session::SessionMetadata,
    _published_path: Option<&PathBuf>,
    wanted: &str,
) -> bool {
    if let SessionDestination::File(path) = &session.destination {
        return project::stable_file_id(path) == wanted;
    }
    metadata_file_matches(&session.metadata, wanted)
}

fn editor_matches(editor: &Editor, identity: &project::ProjectIdentity) -> bool {
    match identity {
        project::ProjectIdentity::File(file) => {
            editor.opening_project.as_ref() == Some(identity)
                || editor.published.as_ref().is_some_and(|published| {
                    published.session.as_ref().is_some_and(|session| {
                        file_session_matches(session, published.path.as_ref(), file)
                    })
                })
        }
        project::ProjectIdentity::Library(id) => {
            editor
                .session
                .as_ref()
                .is_some_and(|session| session.project == *id)
                || editor.opening_project.as_ref() == Some(identity)
                || editor
                    .published
                    .as_ref()
                    .is_some_and(|published| published.project == *id)
                || editor
                    .published
                    .as_ref()
                    .is_some_and(|published| {
                        published_identity(published).as_ref() == Some(identity)
                    })
        }
    }
}

fn idle_ready(editor: &Editor) -> bool {
    editor.ready
        && editor.session.is_none()
        && !editor.busy
        && !editor.closing
        && !editor.opening
        && editor.queued_open.is_none()
}

fn attaching_idle(editor: &Editor) -> bool {
    !editor.ready && !editor.closing && !editor.opening && editor.queued_open.is_none()
}

fn route_open(
    invoker: Option<WeakEntity<Editor>>,
    source: SessionSource,
    activation_token: Option<&str>,
    cx: &mut App,
) {
    if cx.try_global::<Router>().is_none() {
        if let Some(invoker) = invoker.and_then(|entity| entity.upgrade()) {
            let _ = invoker.update(cx, |editor, cx| editor.open(source, cx));
        }
        return;
    }
    let identity = project::source_identity(&source);
    let entries = cx.global::<Router>().windows.clone();
    if let Some(identity) = &identity {
        for entry in &entries {
            let Some(editor) = entry.editor.upgrade() else {
                continue;
            };
            if editor_matches(editor.read(cx), identity) {
                activate_entry(entry, activation_token, cx);
                return;
            }
        }
    }

    let mut chosen = invoker
        .and_then(|entity| entity.upgrade())
        .filter(|editor| idle_ready(editor.read(cx)))
        .map(|editor| (None, editor));
    if chosen.is_none() {
        for entry in &entries {
            let Some(editor) = entry.editor.upgrade() else {
                continue;
            };
            if idle_ready(editor.read(cx)) {
                chosen = Some((Some(entry.clone()), editor));
                break;
            }
        }
    }
    if chosen.is_none() {
        for entry in &entries {
            let Some(editor) = entry.editor.upgrade() else {
                continue;
            };
            if attaching_idle(editor.read(cx)) {
                chosen = Some((Some(entry.clone()), editor));
                break;
            }
        }
    }

    if let Some((entry, editor)) = chosen {
        let _ = editor.update(cx, |editor, cx| editor.open(source, cx));
        if let Some(entry) = entry {
            activate_entry(&entry, activation_token, cx);
        }
        return;
    }
    match open_window(Some(source), cx) {
        Ok(handle) => activate_handle(&handle, activation_token, cx),
        Err(error) => eprintln!("powermove: could not open project window: {error:#}"),
    }
}

pub fn install_close_interceptor(window: &mut Window, editor: WeakEntity<Editor>, cx: &App) {
    window.on_window_should_close(cx, move |window, cx| {
        editor
            .update(cx, |editor, cx| {
                if editor.session.is_none() {
                    true
                } else {
                    editor.request_close(super::CloseIntent::Window, window, cx);
                    false
                }
            })
            .unwrap_or(true)
    });
}

pub fn open_window(
    source: Option<SessionSource>,
    cx: &mut App,
) -> anyhow::Result<AnyWindowHandle> {
    let (kernel, profile, fonts, audio) = {
        let router = cx.global::<Router>();
        (
            router.kernel.clone(),
            router.profile.clone(),
            router.fonts.clone(),
            router.audio.clone(),
        )
    };
    let bounds = Bounds::centered(None, size(px(1190.), px(770.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        app_id: Some(pm_shell::linux::APP_ID.into()),
        ..Default::default()
    };
    let (window, editor) = workspace::open(options, kernel, profile, fonts, audio, source, cx)?;
    let weak = editor.downgrade();
    let _ = window.update(cx, |_, window, cx| {
        install_close_interceptor(window, weak.clone(), cx)
    });
    let handle: AnyWindowHandle = window.into();
    let router = cx.global_mut::<Router>();
    let key = router.next_window;
    router.next_window += 1;
    router.windows.push(WindowEntry {
        key,
        handle: handle.clone(),
        editor: weak,
    });
    Ok(handle)
}

pub fn window_closed(id: WindowId, cx: &mut App) {
    if cx.try_global::<Router>().is_none() {
        return;
    }
    let (quitting, closing, empty) = {
        let router = cx.global_mut::<Router>();
        if let Some(index) = router
            .windows
            .iter()
            .position(|entry| entry.handle.window_id() == id)
        {
            router.windows.remove(index);
        }
        (
            router.quit.is_some(),
            router
                .quit
                .as_ref()
                .is_some_and(|quit| quit.stage == QuitStage::Closing),
            router.windows.is_empty(),
        )
    };
    if !quitting {
        persist_windows(cx);
    } else if closing {
        if empty {
            cx.quit();
        }
    } else {
        abort_quit(cx);
    }
}

pub fn request_quit(cx: &mut App) {
    if cx.try_global::<Router>().is_none() {
        cx.quit();
        return;
    }
    if cx.global::<Router>().quit.is_some() {
        return;
    }
    let entries = cx.global::<Router>().windows.clone();
    if entries.is_empty() {
        cx.quit();
        return;
    }
    for entry in &entries {
        let Some(editor) = entry.editor.upgrade() else {
            continue;
        };
        if editor.read(cx).closing {
            activate_entry(entry, None, cx);
            return;
        }
    }
    for entry in &entries {
        let Some(editor) = entry.editor.upgrade() else {
            continue;
        };
        if editor.read(cx).busy || editor.read(cx).opening {
            let _ = editor.update(cx, |editor, cx| {
                editor.message("Finish the current operation before quitting", cx)
            });
            activate_entry(entry, None, cx);
            return;
        }
    }
    let mut dirty = Vec::new();
    for entry in &entries {
        let Some(editor) = entry.editor.upgrade() else {
            continue;
        };
        let editor = editor.read(cx);
        if editor.session.is_some()
            && editor
                .published
                .as_ref()
                .is_some_and(|published| published.dirty)
        {
            dirty.push(entry.key);
        }
    }
    cx.global_mut::<Router>().quit = Some(QuitState {
        tracker: QuitDecisionTracker::start(dirty),
        stage: QuitStage::Collecting,
        saves: VecDeque::new(),
        active_save: None,
    });
    ask_next_quit_decision(cx);
}

fn ask_next_quit_decision(cx: &mut App) {
    let Some((key, entries)) = cx.try_global::<Router>().map(|router| {
        (
            router
                .quit
                .as_ref()
                .and_then(|quit| quit.tracker.pending.front().copied()),
            router.windows.clone(),
        )
    }) else {
        return;
    };
    let Some(key) = key else {
        begin_quit_saves(cx);
        return;
    };
    let Some(entry) = entries.iter().find(|entry| entry.key == key).cloned() else {
        quit_decision(key, QuitDecision::DontSave, cx);
        return;
    };
    let Some(editor) = entry.editor.upgrade() else {
        quit_decision(key, QuitDecision::DontSave, cx);
        return;
    };
    let asked = entry.handle.update(cx, |_, window, cx| {
        editor.update(cx, |editor, cx| editor.ask_quit_decision(key, window, cx))
    });
    if asked.is_err() {
        quit_decision(key, QuitDecision::Cancel, cx);
    }
}

pub(super) fn quit_decision(key: u64, decision: QuitDecision, cx: &mut App) {
    let progress = {
        let router = cx.global_mut::<Router>();
        let Some(quit) = router.quit.as_mut() else {
            return;
        };
        if quit.stage != QuitStage::Collecting {
            return;
        }
        quit.tracker.decide(key, decision)
    };
    match progress {
        DecisionProgress::Cancelled => abort_quit(cx),
        DecisionProgress::Waiting => ask_next_quit_decision(cx),
        DecisionProgress::Ready => begin_quit_saves(cx),
    }
}

fn begin_quit_saves(cx: &mut App) {
    let (entries, saves) = {
        let router = cx.global_mut::<Router>();
        let Some(quit) = router.quit.as_mut() else {
            return;
        };
        if quit.stage != QuitStage::Collecting {
            return;
        }
        let entries = router.windows.clone();
        let saves = entries
            .iter()
            .filter_map(|entry| {
                (quit.tracker.decisions.get(&entry.key) == Some(&QuitDecision::Save))
                    .then_some(entry.key)
            })
            .collect::<VecDeque<_>>();
        quit.stage = QuitStage::Saving;
        quit.saves = saves.clone();
        (entries, saves)
    };
    let _ = (entries, saves);
    start_next_quit_save(cx);
}

fn start_next_quit_save(cx: &mut App) {
    let next = {
        let router = cx.global_mut::<Router>();
        let Some(quit) = router.quit.as_mut() else {
            return;
        };
        if quit.stage != QuitStage::Saving {
            return;
        }
        let next = quit.saves.pop_front();
        quit.active_save = next;
        next.map(|key| {
            router
                .windows
                .iter()
                .find(|entry| entry.key == key)
                .cloned()
                .map(|entry| (key, entry))
        })
    };
    let Some(Some((key, entry))) = next else {
        finish_quit_saves(cx);
        return;
    };
    let Some(editor) = entry.editor.upgrade() else {
        quit_save_finished(key, Err("The window closed before saving".into()), cx);
        return;
    };
    let started = entry.handle.update(cx, |_, _window, cx| {
        editor.update(cx, |editor, cx| editor.save_for_quit(key, cx))
    });
    if started.is_err() {
        quit_save_finished(key, Err("The window closed before saving".into()), cx);
    }
}

pub(super) fn quit_save_finished(key: u64, result: Result<(), String>, cx: &mut App) {
    let finished = {
        let router = cx.global_mut::<Router>();
        let Some(quit) = router.quit.as_mut() else {
            return;
        };
        if quit.stage != QuitStage::Saving || quit.active_save != Some(key) {
            return;
        }
        quit.active_save = None;
        true
    };
    if !finished {
        return;
    }
    if result.is_err() {
        abort_quit(cx);
    } else {
        start_next_quit_save(cx);
    }
}

fn finish_quit_saves(cx: &mut App) {
    persist_windows_for_quit(cx);
    let entries = {
        let router = cx.global_mut::<Router>();
        let Some(quit) = router.quit.as_mut() else {
            return;
        };
        quit.stage = QuitStage::Closing;
        router.windows.clone()
    };
    if entries.is_empty() {
        cx.quit();
        return;
    }
    for entry in entries {
        let Some(editor) = entry.editor.upgrade() else {
            forget(entry.handle, cx);
            continue;
        };
        let discard = cx
            .global::<Router>()
            .quit
            .as_ref()
            .and_then(|quit| quit.tracker.decisions.get(&entry.key).copied())
            == Some(QuitDecision::DontSave);
        let closed = entry.handle.update(cx, |_, window, cx| {
            editor.update(cx, |editor, cx| {
                editor.close_session(super::CloseIntent::Quit, discard, window, cx)
            })
        });
        if closed.is_err() {
            forget(entry.handle, cx);
        }
    }
}

fn abort_quit(cx: &mut App) {
    if cx.try_global::<Router>().is_none() {
        return;
    }
    let entries = {
        let router = cx.global_mut::<Router>();
        router.quit = None;
        router.windows.clone()
    };
    for entry in entries {
        if let Some(editor) = entry.editor.upgrade() {
            let _ = editor.update(cx, |editor, cx| {
                editor.closing = false;
                cx.notify();
            });
        }
    }
    cx.defer(persist_windows);
}

pub fn close_aborted(intent: super::CloseIntent, cx: &mut App) {
    if intent == super::CloseIntent::Quit && cx.try_global::<Router>().is_some() {
        abort_quit(cx);
    }
}

pub fn forget(handle: AnyWindowHandle, cx: &mut App) {
    if cx.try_global::<Router>().is_none() {
        return;
    }
    let router = cx.global_mut::<Router>();
    if let Some(index) = router
        .windows
        .iter()
        .position(|entry| entry.handle == handle)
    {
        router.windows.remove(index);
    }
}

pub fn refresh_recents(cx: &mut App) {
    if cx.try_global::<Router>().is_none() {
        return;
    }
    let kernel = {
        let router = cx.global_mut::<Router>();
        if router.recent_loading {
            return;
        }
        router.recent_loading = true;
        router.kernel.clone()
    };
    cx.spawn(async move |cx| {
        let result = project::recent(&kernel).await;
        let _ = cx.update(|cx| {
            let (entries, recent) = {
                let router = cx.global_mut::<Router>();
                router.recent_loading = false;
                if let Ok(recent) = result {
                    router.recent = recent;
                }
                (router.windows.clone(), router.recent.clone())
            };
            for entry in entries {
                if let Some(editor) = entry.editor.upgrade() {
                    let recent = recent.clone();
                    let _ = editor.update(cx, |editor, cx| {
                        editor.recent = recent;
                        cx.notify();
                    });
                }
            }
        });
    })
    .detach();
}

pub fn shared_recents(cx: &App) -> Option<Vec<(String, String)>> {
    cx.try_global::<Router>()
        .map(|router| router.recent.clone())
}

fn collect_window_records(cx: &App) -> Option<(PathBuf, Vec<session_store::StoredWindow>)> {
    let router = cx.try_global::<Router>()?;
    let mut windows = Vec::new();
    for entry in &router.windows {
        if let Some(editor) = entry.editor.upgrade()
            && let Some(record) = editor.read(cx).stored_project()
        {
            windows.push(record);
        }
    }
    Some((router.profile.clone(), windows))
}

fn store_window_records(cx: &App) {
    if let Some((profile, windows)) = collect_window_records(cx)
        && let Err(error) = session_store::save(&profile, &windows)
    {
        eprintln!("powermove: could not persist window session: {error:#}");
    }
}

fn persist_windows_for_quit(cx: &mut App) {
    store_window_records(cx);
}

pub fn persist_windows(cx: &mut App) {
    if cx
        .try_global::<Router>()
        .is_some_and(|router| router.quit.is_some())
    {
        return;
    }
    store_window_records(cx);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_routing_identity_follows_the_save_as_destination() {
        let first = PathBuf::from("/tmp/pm-routing-first.pmv");
        let second = PathBuf::from("/tmp/pm-routing-second.pmv");
        let original = project::stable_file_id(&first);
        let moved = project::stable_file_id(&second);
        let session = pm_kernel::session::SessionMetadata {
            handle: pm_kernel::session::SessionHandle {
                project: original.clone(),
                generation: "generation".into(),
            },
            destination: SessionDestination::File(second),
            metadata: pm_model::Value::Null,
        };
        assert!(!file_session_matches(&session, None, &original));
        assert!(file_session_matches(&session, None, &moved));
    }

    #[test]
    fn a_copy_still_routes_its_recorded_file_to_the_same_window() {
        let file = PathBuf::from("/tmp/pm-routing-copy-source.pmv");
        let wanted = project::stable_file_id(&file);
        let metadata = pm_model::json::parse(&format!(
            r#"{{"copyOf":{{"path":{}}}}}"#,
            serde_json::json!(file.to_string_lossy())
        ))
        .unwrap();
        let session = pm_kernel::session::SessionMetadata {
            handle: pm_kernel::session::SessionHandle {
                project: wanted.clone(),
                generation: "generation".into(),
            },
            destination: SessionDestination::Library("copy-session".into()),
            metadata,
        };
        assert!(file_session_matches(&session, None, &wanted));
    }

    #[test]
    fn quit_decisions_are_collected_before_the_quit_is_ready() {
        let mut tracker = QuitDecisionTracker::start([10, 20]);
        assert_eq!(
            tracker.decide(10, QuitDecision::Save),
            DecisionProgress::Waiting
        );
        assert!(!tracker.pending.is_empty());
        assert_eq!(
            tracker.decide(20, QuitDecision::DontSave),
            DecisionProgress::Ready
        );
        assert_eq!(tracker.decisions[&10], QuitDecision::Save);
        assert_eq!(tracker.decisions[&20], QuitDecision::DontSave);
    }

    #[test]
    fn a_cancel_after_another_decision_aborts_before_any_save() {
        let mut tracker = QuitDecisionTracker::start([10, 20]);
        assert_eq!(
            tracker.decide(10, QuitDecision::Save),
            DecisionProgress::Waiting
        );
        assert_eq!(
            tracker.decide(20, QuitDecision::Cancel),
            DecisionProgress::Cancelled
        );
        assert!(!tracker.pending.is_empty());
    }
}
