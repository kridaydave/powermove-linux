//! Linux project-window routing: one instance, one project per window.
use super::{Editor, audio, project, session_store, workspace};
use gpui::{
    AnyWindowHandle, App, Bounds, WeakEntity, Window, WindowBounds, WindowId, WindowOptions, px,
    size,
};
use pm_kernel::{
    KernelHandle,
    session::{
        CloseExpectation, SaveExpectation, SessionDestination, SessionHandle, SessionSource,
    },
};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

/// Controller-facing project-window operations used by Linux routing.
///
/// The legacy Linux `Editor` is the only implementation today. The interface
/// deliberately speaks in close/open/session operations rather than exposing
/// the editor entity, so `session::Controller` can implement the same routing
/// contract when Linux adopts the desktop session architecture.
pub(super) trait ProjectWindow {
    fn clone_box(&self) -> Box<dyn ProjectWindow>;
    fn controller_id(&self) -> u64;
    fn matches_identity(&self, identity: &project::ProjectIdentity, cx: &App) -> bool;
    fn idle_ready(&self, cx: &App) -> bool;
    fn attaching_idle(&self, cx: &App) -> bool;
    fn same_colour_project(&self, project: Option<&str>, cx: &App) -> bool;
    fn own_colour_session_open(&self, cx: &App) -> bool;
    fn settle_colour_edits(&self, cx: &mut App);
    fn message(&self, message: &str, cx: &mut App);
    fn update_agent_client_facts(&self, cx: &mut App);
    fn attachment_ready(&self, cx: &mut App);
    fn open(&self, source: SessionSource, cx: &mut App);
    fn adopt_mcp_session(&self, session: SessionHandle, cx: &mut App);
    fn sessionless(&self, cx: &App) -> bool;
    fn request_close(&self, intent: super::CloseIntent, window: &mut Window, cx: &mut App);
    fn text_session_open(&self, cx: &App) -> bool;
    fn alive(&self) -> bool;
    fn finish_text_before_quit(&self, window: &mut Window, cx: &mut App) -> bool;
    fn closing(&self, cx: &App) -> bool;
    fn busy_or_opening(&self, cx: &App) -> bool;
    fn quit_window_state(&self, key: u64, cx: &App) -> QuitWindowState;
    fn ask_quit_decision(&self, key: u64, window: &mut Window, cx: &mut App) -> bool;
    fn save_for_quit(&self, key: u64, expectation: SaveExpectation, cx: &mut App) -> bool;
    fn close_session(
        &self,
        intent: super::CloseIntent,
        discard: bool,
        expectation: Option<CloseExpectation>,
        window: &mut Window,
        cx: &mut App,
    ) -> bool;
    fn clear_closing(&self, cx: &mut App);
    fn set_recent(&self, recent: Vec<(String, String)>, cx: &mut App);
    fn stored_project(&self, cx: &App) -> Option<session_store::StoredWindow>;
    fn refresh_home(&self, cx: &mut App);
}

impl Clone for Box<dyn ProjectWindow> {
    fn clone(&self) -> Self {
        self.clone_box()
    }
}

#[derive(Clone)]
pub(super) struct EditorProjectWindow {
    editor: WeakEntity<Editor>,
}

impl EditorProjectWindow {
    pub(super) fn new(editor: WeakEntity<Editor>) -> Self {
        Self { editor }
    }

    fn read<R>(&self, cx: &App, read: impl FnOnce(&Editor) -> R) -> Option<R> {
        self.editor.upgrade().map(|editor| read(editor.read(cx)))
    }

    fn update<R>(
        &self,
        cx: &mut App,
        update: impl FnOnce(&mut Editor, &mut gpui::Context<Editor>) -> R,
    ) -> Option<R> {
        let editor = self.editor.upgrade()?;
        Some(editor.update(cx, update))
    }
}

impl ProjectWindow for EditorProjectWindow {
    fn clone_box(&self) -> Box<dyn ProjectWindow> {
        Box::new(self.clone())
    }

    fn controller_id(&self) -> u64 {
        self.editor.entity_id().as_u64()
    }

    fn matches_identity(&self, identity: &project::ProjectIdentity, cx: &App) -> bool {
        self.read(cx, |editor| editor_matches(editor, identity))
            .unwrap_or(false)
    }

    fn idle_ready(&self, cx: &App) -> bool {
        self.read(cx, idle_ready).unwrap_or(false)
    }

    fn attaching_idle(&self, cx: &App) -> bool {
        self.read(cx, attaching_idle).unwrap_or(false)
    }

    fn same_colour_project(&self, project: Option<&str>, cx: &App) -> bool {
        self.read(cx, |editor| same_colour_project(editor, project))
            .unwrap_or(false)
    }

    fn own_colour_session_open(&self, cx: &App) -> bool {
        self.editor
            .upgrade()
            .is_some_and(|editor| editor.read(cx).own_colour_session_open(cx))
    }

    fn settle_colour_edits(&self, cx: &mut App) {
        self.update(cx, |editor, cx| editor.settle_colour_edits(cx));
    }

    fn message(&self, message: &str, cx: &mut App) {
        self.update(cx, |editor, cx| editor.message(message, cx));
    }

    fn update_agent_client_facts(&self, cx: &mut App) {
        self.update(cx, |editor, cx| editor.update_agent_client_facts(cx));
    }

    fn attachment_ready(&self, cx: &mut App) {
        self.update(cx, |editor, cx| {
            if matches!(editor.attachment, super::EditorAttachment::Failed(_)) {
                editor.attachment_ready(cx);
            }
        });
    }

    fn open(&self, source: SessionSource, cx: &mut App) {
        self.update(cx, |editor, cx| editor.open(source, cx));
    }

    fn adopt_mcp_session(&self, session: SessionHandle, cx: &mut App) {
        self.update(cx, |editor, cx| editor.adopt_mcp_session(session, cx));
    }

    fn sessionless(&self, cx: &App) -> bool {
        self.read(cx, |editor| editor.session.is_none())
            .unwrap_or(true)
    }

    fn request_close(&self, intent: super::CloseIntent, window: &mut Window, cx: &mut App) {
        self.update(cx, |editor, cx| {
            editor.request_close(intent, window, cx);
        });
    }

    fn text_session_open(&self, cx: &App) -> bool {
        self.editor
            .upgrade()
            .is_some_and(|editor| editor.read(cx).text_session_open(cx))
    }

    fn alive(&self) -> bool {
        self.editor.upgrade().is_some()
    }

    fn finish_text_before_quit(&self, window: &mut Window, cx: &mut App) -> bool {
        self.update(cx, |editor, cx| editor.finish_text_before_quit(window, cx))
            .unwrap_or(false)
    }

    fn closing(&self, cx: &App) -> bool {
        self.read(cx, |editor| editor.closing).unwrap_or(false)
    }

    fn busy_or_opening(&self, cx: &App) -> bool {
        self.read(cx, |editor| editor.busy || editor.opening)
            .unwrap_or(false)
    }

    fn quit_window_state(&self, key: u64, cx: &App) -> QuitWindowState {
        self.read(cx, |editor| QuitWindowState {
            key,
            revision: current_revision(editor),
            dirty: dirty_for_quit(editor),
        })
        .unwrap_or(QuitWindowState {
            key,
            revision: None,
            dirty: false,
        })
    }

    fn ask_quit_decision(&self, key: u64, window: &mut Window, cx: &mut App) -> bool {
        self.update(cx, |editor, cx| editor.ask_quit_decision(key, window, cx))
            .is_some()
    }

    fn save_for_quit(&self, key: u64, expectation: SaveExpectation, cx: &mut App) -> bool {
        self.update(cx, |editor, cx| editor.save_for_quit(key, expectation, cx))
            .is_some()
    }

    fn close_session(
        &self,
        intent: super::CloseIntent,
        discard: bool,
        expectation: Option<CloseExpectation>,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        self.update(cx, |editor, cx| {
            editor.close_session(intent, discard, expectation, window, cx);
        })
        .is_some()
    }

    fn clear_closing(&self, cx: &mut App) {
        self.update(cx, |editor, cx| {
            editor.closing = false;
            cx.notify();
        });
    }

    fn set_recent(&self, recent: Vec<(String, String)>, cx: &mut App) {
        self.update(cx, |editor, cx| {
            editor.recent = recent;
            cx.notify();
        });
    }

    fn stored_project(&self, cx: &App) -> Option<session_store::StoredWindow> {
        self.read(cx, |editor| editor.stored_project()).flatten()
    }

    fn refresh_home(&self, cx: &mut App) {
        let _ = self.update(cx, |editor, cx| editor.refresh_home_library(cx));
    }
}

#[derive(Clone)]
struct WindowEntry {
    key: u64,
    handle: AnyWindowHandle,
    project: Box<dyn ProjectWindow>,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CoveredRevision {
    document: u64,
    revision: u64,
}

impl CoveredRevision {
    pub(super) fn of(published: &pm_kernel::Published) -> Self {
        Self {
            document: published.snapshot.doc_id,
            revision: published.revision(),
        }
    }

    pub(super) fn unknown() -> Self {
        Self {
            document: 0,
            revision: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CoveredDecision {
    decision: QuitDecision,
    revision: CoveredRevision,
}

#[derive(Clone, Debug)]
struct QuitDecisionTracker {
    pending: VecDeque<u64>,
    decisions: HashMap<u64, CoveredDecision>,
}

impl QuitDecisionTracker {
    fn start(keys: impl IntoIterator<Item = u64>) -> Self {
        Self {
            pending: keys.into_iter().collect(),
            decisions: HashMap::new(),
        }
    }

    fn decide(
        &mut self,
        key: u64,
        decision: QuitDecision,
        revision: CoveredRevision,
    ) -> DecisionProgress {
        if decision == QuitDecision::Cancel {
            self.decisions
                .insert(key, CoveredDecision { decision, revision });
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
        self.decisions
            .insert(key, CoveredDecision { decision, revision });
        if self.pending.is_empty() {
            DecisionProgress::Ready
        } else {
            DecisionProgress::Waiting
        }
    }

    fn reask(&mut self, key: u64) -> bool {
        self.decisions.remove(&key);
        if self.pending.iter().any(|pending| *pending == key) {
            return false;
        }
        self.pending.push_back(key);
        true
    }

    fn invalidate(&mut self, key: u64) -> Option<DecisionProgress> {
        let mut found = self.decisions.remove(&key).is_some();
        if self.pending.front().copied() == Some(key) {
            self.pending.pop_front();
            found = true;
        } else {
            let before = self.pending.len();
            self.pending.retain(|pending| *pending != key);
            found |= self.pending.len() != before;
        }
        if !found {
            return None;
        }
        Some(if self.pending.is_empty() {
            DecisionProgress::Ready
        } else {
            DecisionProgress::Waiting
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QuitStage {
    KeySave,
    Collecting,
    Saving,
    Closing,
}

#[derive(Debug)]
struct QuitState {
    tracker: QuitDecisionTracker,
    stage: QuitStage,
    saves: VecDeque<(u64, CoveredRevision)>,
    active_save: Option<u64>,
    closing: HashSet<u64>,
    token: u64,
}

pub(super) enum QuitSaveOutcome {
    Saved,
    Mismatch,
    Failed,
}

impl QuitState {
    fn ready_to_save(&self) -> bool {
        self.stage == QuitStage::Collecting
            && self.tracker.pending.is_empty()
            && self.closing.is_empty()
    }

    fn reopen_decisions(&mut self, keys: Vec<u64>) -> bool {
        let any = !keys.is_empty();
        let mut required = false;
        for key in keys {
            required |= self.tracker.reask(key);
        }
        if any {
            self.stage = QuitStage::Collecting;
            self.saves.clear();
            self.active_save = None;
        }
        required
    }

    fn reopen_decision(&mut self, key: u64) -> bool {
        self.reopen_decisions(vec![key])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct QuitWindowState {
    key: u64,
    revision: Option<CoveredRevision>,
    dirty: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PlannedQuitClose {
    key: u64,
    discard: bool,
    revision: Option<CoveredRevision>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum QuitClosePlan {
    Prompt(Vec<u64>),
    Close(Vec<PlannedQuitClose>),
}

fn plan_quit_closes(windows: &[QuitWindowState], tracker: &QuitDecisionTracker) -> QuitClosePlan {
    let mut prompt = Vec::new();
    let mut closes = Vec::new();
    for window in windows {
        let decision = tracker.decisions.get(&window.key).copied();
        let answered = decision.filter(|decision| Some(decision.revision) == window.revision);
        if decision.is_some() && answered.is_none() {
            prompt.push(window.key);
            continue;
        }
        if window.dirty {
            if answered.is_some_and(|decision| decision.decision == QuitDecision::DontSave) {
                closes.push(PlannedQuitClose {
                    key: window.key,
                    discard: true,
                    revision: window.revision,
                });
            } else {
                prompt.push(window.key);
            }
            continue;
        }
        closes.push(PlannedQuitClose {
            key: window.key,
            discard: answered.is_some_and(|decision| decision.decision == QuitDecision::DontSave),
            revision: window.revision,
        });
    }
    if prompt.is_empty() {
        QuitClosePlan::Close(closes)
    } else {
        QuitClosePlan::Prompt(prompt)
    }
}

pub struct Router {
    kernel: KernelHandle,
    profile: PathBuf,
    fonts: pm_render::text::host::RenderFonts,
    audio: audio::Audio,
    mcp: Arc<crate::mcp::Host>,
    windows: Vec<WindowEntry>,
    next_window: u64,
    quit: Option<QuitState>,
    next_quit_token: u64,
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
        mcp: Arc<crate::mcp::Host>,
    ) -> Self {
        Self {
            kernel,
            profile,
            fonts,
            audio,
            mcp,
            windows: Vec::new(),
            next_window: 1,
            quit: None,
            next_quit_token: 0,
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
    let launch_geometry = path.as_ref().and_then(|path| {
        let launch_id = project::stable_file_id(path);
        records.iter().find_map(|record| match &record.project {
            session_store::StoredProject::File { path: stored }
                if project::stable_file_id(stored) == launch_id =>
            {
                record.geometry
            }
            _ => None,
        })
    });
    let mut opened = false;
    if let Some(path) = path {
        opened |=
            open_window_with_geometry(Some(SessionSource::File(path)), launch_geometry, cx).is_ok();
    }
    for record in records {
        let geometry = record.geometry;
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
        opened |= open_window_with_geometry(Some(source), geometry, cx).is_ok();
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

pub fn activate_any(token: Option<&str>, cx: &mut App) -> Result<(), String> {
    if let Some(entry) = cx
        .try_global::<Router>()
        .and_then(|router| router.windows.first().cloned())
    {
        activate_entry(&entry, token, cx);
    }
    Ok(())
}

pub fn open_external(
    path: PathBuf,
    activation_token: Option<&str>,
    cx: &mut App,
) -> Result<(), String> {
    route_open(
        None,
        SessionSource::File(project::absolute_file_path(&path)),
        activation_token,
        cx,
    )
}

pub fn open_from_editor(
    editor: &mut Editor,
    source: SessionSource,
    cx: &mut gpui::Context<Editor>,
) {
    if editor.text_session_open(cx) {
        let retry = source.clone();
        if editor.finish_text_edits_then(cx, move |editor, outcome, cx| {
            if outcome == super::TextFinishOutcome::Committed {
                open_from_editor(editor, retry, cx);
            } else {
                editor.message(
                    "The text edit did not finish; the project was not opened",
                    cx,
                );
            }
        }) {
            return;
        }
    }
    if cx.try_global::<Router>().is_none() {
        editor.open(source, cx);
        return;
    }
    let project: Box<dyn ProjectWindow> =
        Box::new(EditorProjectWindow::new(cx.entity().downgrade()));
    cx.defer(move |cx| {
        let _ = route_open(Some(project), source, None, cx);
    });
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
                || editor.published.as_ref().is_some_and(|published| {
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
    editor.attachment == super::EditorAttachment::Pending
        && !editor.closing
        && !editor.opening
        && editor.queued_open.is_none()
}

fn same_colour_project(editor: &Editor, project: Option<&str>) -> bool {
    project.is_none_or(|project| {
        editor
            .session
            .as_ref()
            .is_some_and(|session| session.project == project)
            || editor
                .published
                .as_ref()
                .is_some_and(|published| published.project == project)
    })
}

pub(super) fn colour_open_for_project_except(
    project: Option<&str>,
    except: Option<&gpui::Entity<Editor>>,
    cx: &App,
) -> bool {
    cx.try_global::<Router>().is_some_and(|router| {
        router.windows.iter().any(|entry| {
            if except
                .is_some_and(|except| entry.project.controller_id() == except.entity_id().as_u64())
            {
                return false;
            }
            entry.project.same_colour_project(project, cx)
                && entry.project.own_colour_session_open(cx)
        })
    })
}

pub(super) fn colour_open_for_project(project: Option<&str>, cx: &App) -> bool {
    colour_open_for_project_except(project, None, cx)
}

pub(super) fn settle_colours_for_project(project: Option<&str>, cx: &mut App) {
    let entries = cx
        .try_global::<Router>()
        .map(|router| router.windows.clone())
        .unwrap_or_default();
    for entry in entries {
        if entry.project.same_colour_project(project, cx) {
            entry.project.settle_colour_edits(cx);
        }
    }
}

fn message_colour_quit_timeout(cx: &mut App) {
    let entries = cx
        .try_global::<Router>()
        .map(|router| router.windows.clone())
        .unwrap_or_default();
    for entry in entries {
        if entry.project.own_colour_session_open(cx) {
            entry.project.message(
                "The colour edit is still finishing; try quitting again in a moment",
                cx,
            );
            return;
        }
    }
}

pub fn quitting(cx: &App) -> bool {
    cx.try_global::<Router>()
        .is_some_and(|router| router.quit.is_some())
}

fn reject_open_while_quitting(cx: &App) -> Result<(), String> {
    reject_open_if_quitting(quitting(cx))
}

fn reject_open_if_quitting(quitting: bool) -> Result<(), String> {
    if quitting {
        Err("Powermove is quitting".into())
    } else {
        Ok(())
    }
}

pub fn publish_agent_client_facts(cx: &mut App) {
    if let Some(entries) = cx
        .try_global::<Router>()
        .map(|router| router.windows.clone())
    {
        for entry in entries {
            entry.project.update_agent_client_facts(cx);
        }
        return;
    }
    for editor in super::agent_client_editors() {
        if let Some(editor) = editor.upgrade() {
            let _ = editor.update(cx, |editor, cx| editor.update_agent_client_facts(cx));
        }
    }
}

pub fn attachment_ready(cx: &mut App) {
    let Some(entries) = cx
        .try_global::<Router>()
        .map(|router| router.windows.clone())
    else {
        return;
    };
    for entry in &entries {
        entry.project.attachment_ready(cx);
    }
}

fn route_open(
    invoker: Option<Box<dyn ProjectWindow>>,
    source: SessionSource,
    activation_token: Option<&str>,
    cx: &mut App,
) -> Result<(), String> {
    reject_open_while_quitting(cx)?;
    if cx.try_global::<Router>().is_none() {
        if let Some(invoker) = invoker {
            invoker.open(source, cx);
        }
        return Ok(());
    }
    let (kernel, profile, entries) = {
        let router = cx.global::<Router>();
        (
            router.kernel.clone(),
            router.profile.clone(),
            router.windows.clone(),
        )
    };
    if project::attachment_failure(&profile).is_some() {
        let retry = project::attachment(&kernel, &profile);
        let waiting = gpui::AppContext::background_spawn(cx, async move { retry.wait() });
        let activation_token = activation_token.map(str::to_owned);
        cx.spawn(async move |cx| {
            if waiting.await.is_ok() {
                cx.update(|cx| {
                    attachment_ready(cx);
                    let _ = route_open(invoker, source, activation_token.as_deref(), cx);
                });
            }
        })
        .detach();
        return Ok(());
    }
    let identity = project::source_identity(&source);
    if let Some(identity) = &identity {
        for entry in &entries {
            if entry.project.matches_identity(identity, cx) {
                activate_entry(entry, activation_token, cx);
                return Ok(());
            }
        }
    }

    let mut chosen = invoker
        .filter(|project| project.idle_ready(cx))
        .map(|project| (None, project.clone_box()));
    if chosen.is_none() {
        for entry in &entries {
            if entry.project.idle_ready(cx) {
                chosen = Some((Some(entry.clone()), entry.project.clone()));
                break;
            }
        }
    }
    if chosen.is_none() {
        for entry in &entries {
            if entry.project.attaching_idle(cx) {
                chosen = Some((Some(entry.clone()), entry.project.clone()));
                break;
            }
        }
    }

    if let Some((entry, project)) = chosen {
        project.open(source, cx);
        if let Some(entry) = entry {
            activate_entry(&entry, activation_token, cx);
        }
        return Ok(());
    }
    let handle = open_window(Some(source), cx)
        .map_err(|error| format!("Could not open the project window: {error:#}"))?;
    activate_handle(&handle, activation_token, cx);
    Ok(())
}

#[cfg(test)]
pub(super) fn add_test_window(
    key: u64,
    handle: AnyWindowHandle,
    editor: &gpui::Entity<Editor>,
    cx: &mut App,
) {
    cx.global_mut::<Router>().windows.push(WindowEntry {
        key,
        handle,
        project: Box::new(EditorProjectWindow::new(editor.downgrade())),
    });
}

pub fn install_close_interceptor(window: &mut Window, project: Box<dyn ProjectWindow>, cx: &App) {
    window.on_window_should_close(cx, move |window, cx| {
        if refuse_individual_close(cx) {
            false
        } else if project.sessionless(cx) {
            true
        } else {
            project.request_close(super::CloseIntent::Window, window, cx);
            false
        }
    });
}

pub fn open_window(source: Option<SessionSource>, cx: &mut App) -> anyhow::Result<AnyWindowHandle> {
    open_window_with_geometry(source, None, cx)
}

pub(super) fn restored_window_bounds(
    geometry: Option<session_store::StoredWindowGeometry>,
    fallback: Bounds<gpui::Pixels>,
    displays: &[session_store::DisplayFrame],
) -> WindowBounds {
    let geometry = geometry.and_then(|geometry| session_store::clamp_geometry(geometry, displays));
    let frame = geometry
        .map(|geometry| {
            let origin = match (geometry.x, geometry.y) {
                (Some(x), Some(y)) => gpui::point(px(x as f32), px(y as f32)),
                _ => fallback.origin,
            };
            Bounds {
                origin,
                size: size(px(geometry.width as f32), px(geometry.height as f32)),
            }
        })
        .unwrap_or(fallback);
    if geometry.is_some_and(|geometry| geometry.fullscreen) {
        WindowBounds::Fullscreen(frame)
    } else if geometry.is_some_and(|geometry| geometry.maximized) {
        WindowBounds::Maximized(frame)
    } else {
        WindowBounds::Windowed(frame)
    }
}

fn open_window_with_geometry(
    source: Option<SessionSource>,
    geometry: Option<session_store::StoredWindowGeometry>,
    cx: &mut App,
) -> anyhow::Result<AnyWindowHandle> {
    if quitting(cx) {
        return Err(anyhow::anyhow!("Powermove is quitting"));
    }
    let (kernel, profile, fonts, audio, mcp) = {
        let router = cx.global::<Router>();
        (
            router.kernel.clone(),
            router.profile.clone(),
            router.fonts.clone(),
            router.audio.clone(),
            router.mcp.clone(),
        )
    };
    let fallback = Bounds::centered(None, size(px(1190.), px(770.)), cx);
    let displays: Vec<_> = cx
        .displays()
        .iter()
        .map(|display| {
            let bounds = display.visible_bounds();
            session_store::DisplayFrame {
                x: bounds.origin.x.into(),
                y: bounds.origin.y.into(),
                width: bounds.size.width.into(),
                height: bounds.size.height.into(),
            }
        })
        .collect();
    let window_bounds = restored_window_bounds(geometry, fallback, &displays);
    let options = WindowOptions {
        window_bounds: Some(window_bounds),
        app_id: Some(pm_shell::linux::APP_ID.into()),
        ..Default::default()
    };
    let (window, editor) =
        workspace::open(options, kernel, profile, fonts, audio, mcp, source, cx)?;
    if let Some(geometry) = geometry.filter(|geometry| geometry.fullscreen || geometry.maximized) {
        editor.update(cx, |editor, _| {
            if let Some(host) = &editor.panels.host {
                host.borrow_mut().set_restore_frame([
                    geometry.x.unwrap_or_else(|| fallback.origin.x.into()),
                    geometry.y.unwrap_or_else(|| fallback.origin.y.into()),
                    geometry.width,
                    geometry.height,
                ]);
            }
        });
    }
    let project: Box<dyn ProjectWindow> = Box::new(EditorProjectWindow::new(editor.downgrade()));
    let _ = window.update(cx, |_, window, cx| {
        install_close_interceptor(window, project.clone(), cx)
    });
    let handle: AnyWindowHandle = window.into();
    let router = cx.global_mut::<Router>();
    let key = router.next_window;
    router.next_window += 1;
    router.windows.push(WindowEntry {
        key,
        handle: handle.clone(),
        project,
    });
    Ok(handle)
}

/// Open a project MCP has already opened in a fresh workspace window.
pub fn open_mcp_session(session: SessionHandle, cx: &mut App) {
    let Ok(handle) = open_window(None, cx) else {
        let Some(kernel) = cx
            .try_global::<Router>()
            .map(|router| router.kernel.clone())
        else {
            return;
        };
        std::thread::spawn(move || {
            let _ = kernel
                .shell(pm_kernel::session::ShellCall::DeferClose(session))
                .wait();
        });
        return;
    };
    let id = handle.window_id();
    let mut adopted = false;
    if let Some(editor) = cx
        .try_global::<Router>()
        .and_then(|router| {
            router
                .windows
                .iter()
                .find(|entry| entry.handle.window_id() == id)
                .cloned()
        })
        .map(|entry| entry.project.clone())
    {
        editor.adopt_mcp_session(session.clone(), cx);
        adopted = true;
    }
    if !adopted {
        let kernel = cx
            .try_global::<Router>()
            .map(|router| router.kernel.clone());
        if let Some(kernel) = kernel {
            std::thread::spawn(move || {
                let _ = kernel
                    .shell(pm_kernel::session::ShellCall::DeferClose(session))
                    .wait();
            });
        }
        return;
    }
    activate_handle(&handle, None, cx);
}

/// Refresh every other window's visible Home after a library mutation. The
/// originating controller already refreshes itself through its worker reply.
pub fn refresh_homes(origin_window_id: u64, cx: &mut App) {
    let entries = cx
        .try_global::<Router>()
        .map(|router| router.windows.clone())
        .unwrap_or_default();
    for entry in entries {
        if entry.handle.window_id().as_u64() != origin_window_id {
            entry.project.refresh_home(cx);
        }
    }
}

/// Adopt an already-open kernel session through the same one-project-per-window
/// routing as an ordinary open. Prefer the originating Home window while it is
/// not itself opening or closing; otherwise reuse an idle window before opening
/// a fresh project window.
pub fn adopt_opened_session(
    window_id: u64,
    session: SessionHandle,
    new_window: bool,
    cx: &mut App,
) {
    if quitting(cx) {
        let Some(kernel) = cx
            .try_global::<Router>()
            .map(|router| router.kernel.clone())
        else {
            return;
        };
        std::thread::spawn(move || {
            let _ = kernel
                .shell(pm_kernel::session::ShellCall::DeferClose(session))
                .wait();
        });
        return;
    }
    if !new_window
        && let Some((entry, project)) = cx
            .try_global::<Router>()
            .and_then(|router| {
                router
                    .windows
                    .iter()
                    .find(|entry| entry.handle.window_id().as_u64() == window_id)
                    .cloned()
            })
            .map(|entry| (entry.clone(), entry.project.clone()))
        && project.sessionless(cx)
        && !project.busy_or_opening(cx)
        && !project.closing(cx)
    {
        project.adopt_mcp_session(session, cx);
        activate_entry(&entry, None, cx);
        return;
    }
    if !new_window
        && let Some(entry) = cx.try_global::<Router>().and_then(|router| {
            router
                .windows
                .iter()
                .find(|entry| entry.project.idle_ready(cx))
                .cloned()
        })
    {
        entry.project.adopt_mcp_session(session, cx);
        activate_entry(&entry, None, cx);
        return;
    }
    open_mcp_session(session, cx);
}

/// Bring the window that owns an open library project forward.
pub fn focus_project(project: &str, cx: &mut App) -> bool {
    let identity = project::ProjectIdentity::Library(project.to_owned());
    let Some(entry) = cx.try_global::<Router>().and_then(|router| {
        router
            .windows
            .iter()
            .find(|entry| entry.project.matches_identity(&identity, cx))
            .cloned()
    }) else {
        return false;
    };
    activate_entry(&entry, None, cx);
    true
}

pub fn window_closed(id: WindowId, cx: &mut App) {
    if cx.try_global::<Router>().is_none() {
        return;
    }
    let (quitting, stage, empty, key, issued_close) = {
        let router = cx.global_mut::<Router>();
        let key = router
            .windows
            .iter()
            .position(|entry| entry.handle.window_id() == id)
            .map(|index| router.windows.remove(index).key);
        let issued_close = key.is_some_and(|key| {
            router
                .quit
                .as_mut()
                .is_some_and(|quit| quit.closing.remove(&key))
        });
        (
            router.quit.is_some(),
            router.quit.as_ref().map(|quit| quit.stage),
            router.windows.is_empty(),
            key,
            issued_close,
        )
    };
    if !quitting {
        persist_windows(cx);
        return;
    }
    if key.is_none() {
        return;
    }
    if issued_close {
        if empty {
            cx.quit();
        } else if stage == Some(QuitStage::Collecting) {
            continue_quit_decisions(cx);
        }
        return;
    }
    match stage {
        Some(QuitStage::Closing) => {
            if empty {
                cx.quit();
            }
        }
        Some(QuitStage::Saving) => abort_quit(cx),
        Some(QuitStage::KeySave) => {
            if key.is_some() {
                abort_quit(cx);
            }
        }
        Some(QuitStage::Collecting) => {
            if key
                .and_then(|key| invalidate_quit_window(key, cx))
                .is_none()
            {
                abort_quit(cx);
            }
        }
        None => {}
    }
}

fn invalidate_quit_window(key: u64, cx: &mut App) -> Option<()> {
    let progress = {
        let router = cx.global_mut::<Router>();
        router
            .quit
            .as_mut()
            .filter(|quit| quit.stage == QuitStage::Collecting)
            .and_then(|quit| quit.tracker.invalidate(key))
    }?;
    match progress {
        DecisionProgress::Cancelled => {}
        DecisionProgress::Waiting => ask_next_quit_decision(cx),
        DecisionProgress::Ready => continue_quit_decisions(cx),
    }
    Some(())
}

pub fn refuse_individual_close(cx: &mut App) -> bool {
    let active = cx.try_global::<Router>().and_then(|router| {
        let key = router
            .quit
            .as_ref()
            .and_then(|quit| quit.tracker.pending.front().copied())?;
        router
            .windows
            .iter()
            .find(|entry| entry.key == key)
            .cloned()
    });
    if let Some(entry) = active {
        activate_entry(&entry, None, cx);
    }
    cx.try_global::<Router>()
        .is_some_and(|router| router.quit.is_some())
}

const QUIT_KEY_SAVE_WAIT: Duration = Duration::from_millis(1500);
const QUIT_KEY_SAVE_CANCEL_GRACE: Duration = Duration::from_millis(500);
const QUIT_KEY_SAVE_POLL: Duration = Duration::from_millis(25);
const QUIT_COLOUR_WAIT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeySaveWaitAction {
    Wait,
    Cancel,
    Proceed,
    Finished,
    ColourTimedOut,
}

fn key_save_wait_action(elapsed: Duration, saving: bool, cancelled: bool) -> KeySaveWaitAction {
    if !saving {
        KeySaveWaitAction::Finished
    } else if !cancelled && elapsed >= QUIT_KEY_SAVE_WAIT {
        KeySaveWaitAction::Cancel
    } else if cancelled && elapsed >= QUIT_KEY_SAVE_WAIT + QUIT_KEY_SAVE_CANCEL_GRACE {
        KeySaveWaitAction::Proceed
    } else {
        KeySaveWaitAction::Wait
    }
}

fn quit_preflight_action(
    elapsed: Duration,
    colour_open: bool,
    saving: bool,
    cancelled: bool,
    key_save_done: bool,
) -> KeySaveWaitAction {
    if colour_open && elapsed >= QUIT_COLOUR_WAIT {
        KeySaveWaitAction::ColourTimedOut
    } else if colour_open {
        KeySaveWaitAction::Wait
    } else if key_save_done {
        KeySaveWaitAction::Finished
    } else {
        key_save_wait_action(elapsed, saving, cancelled)
    }
}

fn next_quit_token(cx: &mut App) -> u64 {
    let router = cx.global_mut::<Router>();
    router.next_quit_token += 1;
    router.next_quit_token
}

fn quit_token_is_current(token: u64, cx: &App) -> bool {
    cx.try_global::<Router>().is_some_and(|router| {
        router
            .quit
            .as_ref()
            .is_some_and(|quit| quit.token == token && quit.stage == QuitStage::KeySave)
    })
}

fn wait_for_quit_preflight(token: u64, key_save_done: bool, cx: &mut App) {
    cx.spawn(async move |cx| {
        let started = Instant::now();
        let mut cancelled = false;
        loop {
            cx.background_executor().timer(QUIT_KEY_SAVE_POLL).await;
            let step = cx.update(|cx| {
                if !quit_token_is_current(token, cx) {
                    return KeySaveWaitAction::Finished;
                }
                let colour_open = colour_open_for_project(None, cx);
                if colour_open {
                    settle_colours_for_project(None, cx);
                }
                let mut accounts = super::key_prompt::saving_openai_accounts(cx);
                accounts.sort_by_key(|accounts| std::sync::Arc::as_ptr(accounts) as usize);
                accounts.dedup_by_key(|accounts| std::sync::Arc::as_ptr(accounts) as usize);
                let key_action =
                    key_save_wait_action(started.elapsed(), !accounts.is_empty(), cancelled);
                let action = quit_preflight_action(
                    started.elapsed(),
                    colour_open,
                    !accounts.is_empty(),
                    cancelled,
                    key_save_done,
                );
                if !key_save_done && key_action == KeySaveWaitAction::Cancel {
                    for accounts in &accounts {
                        accounts.cancel_openai_key_saves();
                    }
                }
                action
            });
            match step {
                KeySaveWaitAction::Wait => {}
                KeySaveWaitAction::Cancel => cancelled = true,
                KeySaveWaitAction::ColourTimedOut => {
                    cx.update(|cx| {
                        message_colour_quit_timeout(cx);
                        abort_quit(cx);
                    });
                    return;
                }
                KeySaveWaitAction::Proceed | KeySaveWaitAction::Finished => {
                    cx.update(|cx| begin_quit_collection(token, cx));
                    return;
                }
            }
        }
    })
    .detach();
}

fn start_key_save_quit(cx: &mut App) {
    let token = next_quit_token(cx);
    cx.global_mut::<Router>().quit = Some(QuitState {
        tracker: QuitDecisionTracker::start([]),
        stage: QuitStage::KeySave,
        saves: VecDeque::new(),
        active_save: None,
        closing: HashSet::new(),
        token,
    });
    settle_colours_for_project(None, cx);
    wait_for_quit_preflight(token, false, cx);
}

fn quit_collection_blocked(entries: &[WindowEntry], cx: &mut App) -> bool {
    let mut finishing_text = false;
    for entry in entries {
        if !entry.project.text_session_open(cx) {
            continue;
        }
        finishing_text = true;
        let _ = entry.handle.update(cx, |_, window, cx| {
            entry.project.finish_text_before_quit(window, cx);
        });
    }
    if finishing_text {
        return true;
    }
    for entry in entries {
        if entry.project.closing(cx) {
            activate_entry(entry, None, cx);
            return true;
        }
    }
    for entry in entries {
        if entry.project.busy_or_opening(cx) {
            entry
                .project
                .message("Finish the current operation before quitting", cx);
            activate_entry(entry, None, cx);
            return true;
        }
    }
    false
}

fn dirty_quit_windows(entries: &[WindowEntry], cx: &App) -> Vec<u64> {
    let mut dirty = Vec::new();
    for entry in entries {
        if entry.project.quit_window_state(entry.key, cx).dirty {
            dirty.push(entry.key);
        }
    }
    dirty
}

fn collect_quit_decisions(token: Option<u64>, cx: &mut App) {
    collect_quit_decisions_after_key_save(token, false, cx);
}

fn collect_quit_decisions_after_key_save(token: Option<u64>, key_save_done: bool, cx: &mut App) {
    let waiting_for_key_save = match token {
        Some(token) => {
            if !quit_token_is_current(token, cx) {
                return;
            }
            true
        }
        None => {
            if cx.global::<Router>().quit.is_some() {
                return;
            }
            false
        }
    };
    let entries = cx.global::<Router>().windows.clone();
    if entries.is_empty() {
        cx.quit();
        return;
    }
    if quit_collection_blocked(&entries, cx) {
        if waiting_for_key_save {
            abort_quit(cx);
        }
        return;
    }
    let colour_open = colour_open_for_project(None, cx);
    let key_save_pending =
        !key_save_done && !super::key_prompt::saving_openai_accounts(cx).is_empty();
    if colour_open || key_save_pending {
        if let Some(token) = token {
            wait_for_quit_preflight(token, key_save_done, cx);
        } else {
            start_key_save_quit(cx);
        }
        return;
    }
    let dirty = dirty_quit_windows(&entries, cx);
    if let Some(token) = token {
        let router = cx.global_mut::<Router>();
        let Some(quit) = router.quit.as_mut() else {
            return;
        };
        if quit.token != token || quit.stage != QuitStage::KeySave {
            return;
        }
        quit.tracker = QuitDecisionTracker::start(dirty);
        quit.stage = QuitStage::Collecting;
    } else {
        let token = next_quit_token(cx);
        cx.global_mut::<Router>().quit = Some(QuitState {
            tracker: QuitDecisionTracker::start(dirty),
            stage: QuitStage::Collecting,
            saves: VecDeque::new(),
            active_save: None,
            closing: HashSet::new(),
            token,
        });
    }
    ask_next_quit_decision(cx);
}

fn begin_quit_collection(token: u64, cx: &mut App) {
    collect_quit_decisions_after_key_save(Some(token), true, cx);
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
        if super::key_prompt::saving_openai_accounts(cx).is_empty() {
            cx.quit();
        } else {
            start_key_save_quit(cx);
        }
        return;
    }
    collect_quit_decisions(None, cx);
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
        continue_quit_decisions(cx);
        return;
    };
    let Some(entry) = entries.iter().find(|entry| entry.key == key).cloned() else {
        invalidate_quit_window(key, cx);
        return;
    };
    if !entry.project.alive() {
        invalidate_quit_window(key, cx);
        return;
    }
    activate_entry(&entry, None, cx);
    let asked = entry.handle.update(cx, |_, window, cx| {
        entry.project.ask_quit_decision(key, window, cx)
    });
    if !matches!(asked, Ok(true)) {
        invalidate_quit_window(key, cx);
    }
}

pub(super) fn quit_decision(
    key: u64,
    decision: QuitDecision,
    revision: CoveredRevision,
    cx: &mut App,
) {
    let progress = {
        let router = cx.global_mut::<Router>();
        let Some(quit) = router.quit.as_mut() else {
            return;
        };
        if quit.stage != QuitStage::Collecting {
            return;
        }
        quit.tracker.decide(key, decision, revision)
    };
    match progress {
        DecisionProgress::Cancelled => abort_quit(cx),
        DecisionProgress::Waiting => ask_next_quit_decision(cx),
        DecisionProgress::Ready => continue_quit_decisions(cx),
    }
}

fn current_revision(editor: &Editor) -> Option<CoveredRevision> {
    editor
        .current_published()
        .as_deref()
        .map(CoveredRevision::of)
}

fn dirty_for_quit(editor: &Editor) -> bool {
    editor.session.is_some()
        && editor
            .current_published()
            .is_some_and(|published| published.dirty)
}

fn continue_quit_decisions(cx: &mut App) {
    let ready = cx
        .try_global::<Router>()
        .is_some_and(|router| router.quit.as_ref().is_some_and(QuitState::ready_to_save));
    if ready {
        begin_quit_saves(cx);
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
                quit.tracker
                    .decisions
                    .get(&entry.key)
                    .filter(|decision| decision.decision == QuitDecision::Save)
                    .map(|decision| (entry.key, decision.revision))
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
        quit.active_save = next.map(|(key, _)| key);
        next.map(|(key, revision)| {
            router
                .windows
                .iter()
                .find(|entry| entry.key == key)
                .cloned()
                .map(|entry| (key, revision, entry))
        })
    };
    let Some(Some((key, revision, entry))) = next else {
        finish_quit_saves(cx);
        return;
    };
    if !entry.project.alive() {
        quit_save_finished(key, QuitSaveOutcome::Failed, cx);
        return;
    }
    let expectation = SaveExpectation {
        document: revision.document,
        revision: revision.revision,
    };
    let started = entry.handle.update(cx, |_, _window, cx| {
        entry.project.save_for_quit(key, expectation, cx)
    });
    if !matches!(started, Ok(true)) {
        quit_save_finished(key, QuitSaveOutcome::Failed, cx);
    }
}

pub(super) fn quit_save_finished(key: u64, result: QuitSaveOutcome, cx: &mut App) {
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
    match result {
        QuitSaveOutcome::Saved => start_next_quit_save(cx),
        QuitSaveOutcome::Failed => abort_quit(cx),
        QuitSaveOutcome::Mismatch => {
            let (required, entry) = {
                let router = cx.global_mut::<Router>();
                let Some(quit) = router.quit.as_mut() else {
                    return;
                };
                let entry = router
                    .windows
                    .iter()
                    .find(|entry| entry.key == key)
                    .cloned();
                (quit.reopen_decision(key), entry)
            };
            if required {
                if let Some(entry) = entry {
                    entry.project.clear_closing(cx);
                }
                ask_next_quit_decision(cx);
            }
        }
    }
}

fn finish_quit_saves(cx: &mut App) {
    let entries = cx.global::<Router>().windows.clone();
    let states = entries
        .iter()
        .map(|entry| entry.project.quit_window_state(entry.key, cx))
        .collect::<Vec<_>>();
    let plan = {
        let router = cx.global::<Router>();
        let Some(quit) = router.quit.as_ref() else {
            return;
        };
        plan_quit_closes(&states, &quit.tracker)
    };
    let closes = match plan {
        QuitClosePlan::Prompt(keys) => {
            let required = {
                let router = cx.global_mut::<Router>();
                router
                    .quit
                    .as_mut()
                    .is_some_and(|quit| quit.reopen_decisions(keys.clone()))
            };
            if required {
                for key in keys {
                    if let Some(entry) = entries.iter().find(|entry| entry.key == key) {
                        entry.project.clear_closing(cx);
                    }
                }
                ask_next_quit_decision(cx);
            }
            return;
        }
        QuitClosePlan::Close(closes) => closes,
    };
    persist_windows_for_quit(cx);
    let entries = {
        let router = cx.global_mut::<Router>();
        let Some(quit) = router.quit.as_mut() else {
            return;
        };
        quit.stage = QuitStage::Closing;
        quit.closing = closes.iter().map(|close| close.key).collect();
        router.windows.clone()
    };
    if entries.is_empty() {
        cx.quit();
        return;
    }
    for close in closes {
        let Some(entry) = entries.iter().find(|entry| entry.key == close.key).cloned() else {
            continue;
        };
        if !entry.project.alive() {
            forget(entry.handle, cx);
            continue;
        }
        let expectation = close.revision.map(|revision| {
            if close.discard {
                CloseExpectation::Discard {
                    document: revision.document,
                    revision: revision.revision,
                }
            } else {
                CloseExpectation::Clean {
                    document: revision.document,
                    revision: revision.revision,
                }
            }
        });
        let closed = entry.handle.update(cx, |_, window, cx| {
            entry.project.close_session(
                super::CloseIntent::Quit,
                close.discard,
                expectation,
                window,
                cx,
            )
        });
        if !matches!(closed, Ok(true)) {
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
        entry.project.clear_closing(cx);
    }
    cx.defer(persist_windows);
}

pub fn close_aborted(intent: super::CloseIntent, cx: &mut App) {
    if intent == super::CloseIntent::Quit && cx.try_global::<Router>().is_some() {
        abort_quit(cx);
    }
}

pub fn close_mismatched(handle: AnyWindowHandle, cx: &mut App) {
    if cx.try_global::<Router>().is_none() {
        return;
    }
    let key = cx
        .global::<Router>()
        .windows
        .iter()
        .find(|entry| entry.handle == handle)
        .map(|entry| entry.key);
    let Some(key) = key else {
        return;
    };
    let required = {
        let router = cx.global_mut::<Router>();
        router
            .quit
            .as_mut()
            .filter(|quit| matches!(quit.stage, QuitStage::Closing | QuitStage::Collecting))
            .map(|quit| {
                quit.closing.remove(&key);
                quit.reopen_decision(key)
            })
    };
    if required == Some(true) {
        ask_next_quit_decision(cx);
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
                entry.project.set_recent(recent.clone(), cx);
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
        if let Some(record) = entry.project.stored_project(cx) {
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

    fn revision(document: u64, revision: u64) -> CoveredRevision {
        CoveredRevision { document, revision }
    }

    #[test]
    fn quit_decisions_are_collected_before_the_quit_is_ready() {
        let mut tracker = QuitDecisionTracker::start([10, 20]);
        assert_eq!(
            tracker.decide(10, QuitDecision::Save, revision(1, 3)),
            DecisionProgress::Waiting
        );
        assert!(!tracker.pending.is_empty());
        assert_eq!(
            tracker.decide(20, QuitDecision::DontSave, revision(2, 4)),
            DecisionProgress::Ready
        );
        assert_eq!(tracker.decisions[&10].decision, QuitDecision::Save);
        assert_eq!(tracker.decisions[&20].decision, QuitDecision::DontSave);
    }

    #[test]
    fn a_cancel_after_another_decision_aborts_before_any_save() {
        let mut tracker = QuitDecisionTracker::start([10, 20]);
        assert_eq!(
            tracker.decide(10, QuitDecision::Save, revision(1, 3)),
            DecisionProgress::Waiting
        );
        assert_eq!(
            tracker.decide(20, QuitDecision::Cancel, revision(2, 4)),
            DecisionProgress::Cancelled
        );
        assert!(!tracker.pending.is_empty());
    }

    #[test]
    fn a_quit_waits_for_a_key_save_then_cancels_within_a_short_bound() {
        assert_eq!(
            key_save_wait_action(Duration::ZERO, true, false),
            KeySaveWaitAction::Wait
        );
        assert_eq!(
            key_save_wait_action(QUIT_KEY_SAVE_WAIT, true, false),
            KeySaveWaitAction::Cancel
        );
        assert_eq!(
            key_save_wait_action(QUIT_KEY_SAVE_WAIT, true, true),
            KeySaveWaitAction::Wait
        );
        assert_eq!(
            key_save_wait_action(QUIT_KEY_SAVE_WAIT + QUIT_KEY_SAVE_CANCEL_GRACE, true, true),
            KeySaveWaitAction::Proceed
        );
        assert_eq!(
            key_save_wait_action(Duration::ZERO, false, false),
            KeySaveWaitAction::Finished
        );
    }

    #[test]
    fn colour_preflight_shares_the_key_save_quit_wait() {
        assert_eq!(
            quit_preflight_action(Duration::ZERO, true, false, false, false),
            KeySaveWaitAction::Wait
        );
        assert_eq!(
            quit_preflight_action(QUIT_COLOUR_WAIT, true, false, false, false),
            KeySaveWaitAction::ColourTimedOut
        );
        assert_eq!(
            quit_preflight_action(Duration::ZERO, false, false, false, false),
            KeySaveWaitAction::Finished
        );
        assert_eq!(
            quit_preflight_action(Duration::ZERO, false, true, false, false),
            KeySaveWaitAction::Wait
        );
        assert_eq!(
            quit_preflight_action(Duration::ZERO, false, true, false, true),
            KeySaveWaitAction::Finished,
            "a completed key-save fallback must not start a fresh bounded wait"
        );
    }

    #[test]
    fn opening_is_rejected_once_quitting_starts() {
        assert_eq!(
            reject_open_if_quitting(true),
            Err("Powermove is quitting".to_owned())
        );
        assert_eq!(reject_open_if_quitting(false), Ok(()));
    }

    fn quit_window(key: u64, revision: CoveredRevision, dirty: bool) -> QuitWindowState {
        QuitWindowState {
            key,
            revision: Some(revision),
            dirty,
        }
    }

    #[test]
    fn close_validation_prompts_for_a_late_dirty_window_before_any_close() {
        let tracker = QuitDecisionTracker::start([]);
        let windows = [
            quit_window(10, revision(1, 3), false),
            quit_window(20, revision(2, 4), true),
        ];

        assert_eq!(
            plan_quit_closes(&windows, &tracker),
            QuitClosePlan::Prompt(vec![20])
        );
    }

    #[test]
    fn close_validation_accepts_clean_and_answered_windows_together() {
        let mut tracker = QuitDecisionTracker::start([20]);
        assert_eq!(
            tracker.decide(20, QuitDecision::DontSave, revision(2, 4)),
            DecisionProgress::Ready
        );
        let windows = [
            quit_window(10, revision(1, 3), false),
            quit_window(20, revision(2, 4), true),
        ];

        assert_eq!(
            plan_quit_closes(&windows, &tracker),
            QuitClosePlan::Close(vec![
                PlannedQuitClose {
                    key: 10,
                    discard: false,
                    revision: Some(revision(1, 3)),
                },
                PlannedQuitClose {
                    key: 20,
                    discard: true,
                    revision: Some(revision(2, 4)),
                },
            ])
        );
    }

    #[test]
    fn close_validation_reprompts_an_answer_a_new_revision_left_behind() {
        let mut tracker = QuitDecisionTracker::start([20]);
        assert_eq!(
            tracker.decide(20, QuitDecision::DontSave, revision(2, 4)),
            DecisionProgress::Ready
        );
        let windows = [quit_window(20, revision(2, 5), true)];

        assert_eq!(
            plan_quit_closes(&windows, &tracker),
            QuitClosePlan::Prompt(vec![20])
        );
    }

    #[test]
    fn close_validation_reprompts_a_save_answer_whose_window_is_dirty_again() {
        let mut tracker = QuitDecisionTracker::start([20]);
        assert_eq!(
            tracker.decide(20, QuitDecision::Save, revision(2, 4)),
            DecisionProgress::Ready
        );
        let windows = [quit_window(20, revision(2, 4), true)];

        assert_eq!(
            plan_quit_closes(&windows, &tracker),
            QuitClosePlan::Prompt(vec![20])
        );
    }

    #[gpui::test]
    fn a_single_window_close_mismatch_reprompts_after_the_close_turn(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::AppContext as _;

        cx.executor().allow_parking();
        let temporary = tempfile::tempdir().unwrap();
        let profile = temporary.path().join("profile");
        let actor = pm_kernel::KernelActor::spawn(Default::default());
        let kernel = actor.handle();
        project::attachment(&kernel, &profile).wait().unwrap();
        let (session, published, _) = pollster::block_on(project::open(
            &kernel,
            &profile,
            SessionSource::New(project::new_project()),
        ))
        .unwrap();
        let fonts = pm_render::text::host::RenderFonts::new(pm_text::host::FontBroker::new());
        let audio = audio::Audio::new().unwrap();
        cx.set_global(Router::new(
            kernel.clone(),
            profile.clone(),
            fonts.clone(),
            audio.clone(),
            crate::mcp::Host::new(kernel.clone(), profile.clone()),
        ));
        let editor = cx.new(|cx| {
            Editor::new(
                kernel.clone(),
                profile.clone(),
                fonts.clone(),
                audio.clone(),
                cx,
            )
        });
        cx.update(|cx| {
            editor.update(cx, |editor, _| {
                editor.ready = true;
                editor.attachment = super::super::EditorAttachment::Ready;
                editor.session = Some(session.clone());
                editor.published = Some(published.clone());
            });
        });
        let window = cx.add_window(|_, _| gpui::EmptyView);
        let handle: AnyWindowHandle = window.into();
        let current = CoveredRevision::of(&published);
        let stale = revision(current.document, current.revision + 1);
        cx.update_global::<Router, _>(|router, _| {
            router.windows.push(WindowEntry {
                key: 1,
                handle,
                project: Box::new(EditorProjectWindow::new(editor.downgrade())),
            });
            let mut tracker = QuitDecisionTracker::start([1]);
            assert_eq!(
                tracker.decide(1, QuitDecision::DontSave, stale),
                DecisionProgress::Ready
            );
            router.quit = Some(QuitState {
                tracker,
                stage: QuitStage::Closing,
                saves: VecDeque::new(),
                active_save: None,
                closing: HashSet::from([1]),
                token: 0,
            });
        });

        window
            .update(cx, |_, window, cx| {
                editor.update(cx, |editor, cx| {
                    editor.close_session(
                        super::super::CloseIntent::Quit,
                        true,
                        Some(CloseExpectation::Discard {
                            document: stale.document,
                            revision: stale.revision,
                        }),
                        window,
                        cx,
                    )
                })
            })
            .unwrap();

        for _ in 0..100 {
            cx.run_until_parked();
            if cx.has_pending_prompt() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            cx.has_pending_prompt(),
            "the mismatch re-prompts after the window and editor updates return"
        );
        cx.read(|cx| {
            let quit = cx.global::<Router>().quit.as_ref().unwrap();
            assert_eq!(quit.stage, QuitStage::Collecting);
            assert_eq!(quit.tracker.pending.front().copied(), Some(1));
            assert!(!quit.closing.contains(&1));
        });
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        actor.shutdown();
    }

    fn bare_editor_fixture(
        cx: &mut gpui::TestAppContext,
    ) -> (
        gpui::Entity<Editor>,
        pm_kernel::KernelActor,
        tempfile::TempDir,
    ) {
        use gpui::AppContext as _;

        let temporary = tempfile::tempdir().unwrap();
        let actor = pm_kernel::KernelActor::spawn(Default::default());
        let kernel = actor.handle();
        let profile = temporary.path().join("profile");
        let fonts = pm_render::text::host::RenderFonts::new(pm_text::host::FontBroker::new());
        let audio = audio::Audio::new().unwrap();
        cx.set_global(Router::new(
            kernel.clone(),
            profile.clone(),
            fonts.clone(),
            audio.clone(),
            crate::mcp::Host::new(kernel.clone(), profile.clone()),
        ));
        let editor = cx.new(|cx| Editor::new(kernel, profile, fonts, audio, cx));
        (editor, actor, temporary)
    }

    fn add_router_window(
        cx: &mut gpui::TestAppContext,
        key: u64,
        editor: &gpui::Entity<Editor>,
    ) -> gpui::WindowHandle<gpui::EmptyView> {
        let window = cx.add_window(|_, _| gpui::EmptyView);
        cx.update_global::<Router, _>(|router, _| {
            router.windows.push(WindowEntry {
                key,
                handle: window.into(),
                project: Box::new(EditorProjectWindow::new(editor.downgrade())),
            });
        });
        window
    }

    #[::core::prelude::v1::test]
    fn a_prepared_open_adopts_into_the_idle_window_that_started_it() {
        use gpui::AppContext as _;

        let cx = &mut gpui::TestAppContext::single();
        cx.executor().allow_parking();
        let temporary = tempfile::tempdir().unwrap();
        let profile = temporary.path().join("profile");
        let actor = pm_kernel::KernelActor::spawn(Default::default());
        let kernel = actor.handle();
        project::attachment(&kernel, &profile).wait().unwrap();
        let (session, _published, _) = pollster::block_on(project::open(
            &kernel,
            &profile,
            SessionSource::New(project::new_project()),
        ))
        .unwrap();
        let fonts = pm_render::text::host::RenderFonts::new(pm_text::host::FontBroker::new());
        let audio = audio::Audio::new().unwrap();
        cx.set_global(Router::new(
            kernel.clone(),
            profile.clone(),
            fonts.clone(),
            audio.clone(),
            crate::mcp::Host::new(kernel.clone(), profile.clone()),
        ));
        let first = cx.new(|cx| {
            Editor::new(
                kernel.clone(),
                profile.clone(),
                fonts.clone(),
                audio.clone(),
                cx,
            )
        });
        let second = cx.new(|cx| {
            Editor::new(
                kernel.clone(),
                profile.clone(),
                fonts.clone(),
                audio.clone(),
                cx,
            )
        });
        cx.update(|cx| {
            for editor in [&first, &second] {
                editor.update(cx, |editor, _| {
                    editor.ready = true;
                    editor.attachment = super::super::EditorAttachment::Ready;
                });
            }
        });
        let _first_window = add_router_window(cx, 101, &first);
        let second_window = add_router_window(cx, 102, &second);

        cx.update(|cx| {
            adopt_opened_session(
                second_window.window_id().as_u64(),
                session.clone(),
                false,
                cx,
            )
        });

        cx.read(|cx| {
            assert!(first.read(cx).session.is_none());
            assert_eq!(second.read(cx).session.as_ref(), Some(&session));
        });
        actor.shutdown();
    }

    #[::core::prelude::v1::test]
    fn a_prepared_open_is_rejected_while_quit_is_collecting_decisions() {
        let cx = &mut gpui::TestAppContext::single();
        let (editor, actor, _temporary) = bare_editor_fixture(cx);
        cx.update(|cx| {
            editor.update(cx, |editor, _| {
                editor.ready = true;
                editor.attachment = super::super::EditorAttachment::Ready;
            });
        });
        let window = add_router_window(cx, 1, &editor);
        cx.update_global::<Router, _>(|router, _| {
            router.quit = Some(QuitState {
                tracker: QuitDecisionTracker::start([1]),
                stage: QuitStage::Collecting,
                saves: VecDeque::new(),
                active_save: None,
                closing: HashSet::new(),
                token: 0,
            });
        });
        let session = SessionHandle {
            project: "project".into(),
            generation: "generation".into(),
        };

        cx.update(|cx| adopt_opened_session(window.window_id().as_u64(), session, false, cx));

        cx.read(|cx| assert!(editor.read(cx).session.is_none()));
        actor.shutdown();
    }

    #[::core::prelude::v1::test]
    fn an_issued_close_completion_does_not_abort_a_save_pass() {
        let cx = &mut gpui::TestAppContext::single();
        let (editor, actor, _temporary) = bare_editor_fixture(cx);
        let closing_window = add_router_window(cx, 1, &editor);
        let _other_window = add_router_window(cx, 2, &editor);
        cx.update_global::<Router, _>(|router, _| {
            router.quit = Some(QuitState {
                tracker: QuitDecisionTracker::start([1, 2]),
                stage: QuitStage::Saving,
                saves: VecDeque::new(),
                active_save: Some(2),
                closing: HashSet::from([1]),
                token: 0,
            });
        });

        cx.update(|cx| window_closed(closing_window.window_id(), cx));

        cx.read(|cx| {
            let quit = cx.global::<Router>().quit.as_ref().unwrap();
            assert_eq!(quit.stage, QuitStage::Saving);
            assert!(!quit.closing.contains(&1));
        });
        actor.shutdown();
    }

    #[::core::prelude::v1::test]
    fn settling_the_last_issued_close_starts_a_waiting_save_pass() {
        let cx = &mut gpui::TestAppContext::single();
        let (editor, actor, _temporary) = bare_editor_fixture(cx);
        let closing_window = add_router_window(cx, 1, &editor);
        let _saving_window = add_router_window(cx, 2, &editor);
        cx.update(|cx| {
            editor.update(cx, |editor, _| {
                editor.session = Some(pm_kernel::session::SessionHandle {
                    project: "project".into(),
                    generation: "generation".into(),
                });
            });
        });
        cx.update_global::<Router, _>(|router, _| {
            let mut tracker = QuitDecisionTracker::start([2]);
            assert_eq!(
                tracker.decide(2, QuitDecision::Save, revision(1, 1)),
                DecisionProgress::Ready
            );
            router.quit = Some(QuitState {
                tracker,
                stage: QuitStage::Collecting,
                saves: VecDeque::new(),
                active_save: None,
                closing: HashSet::from([1]),
                token: 0,
            });
        });

        cx.update(|cx| window_closed(closing_window.window_id(), cx));

        cx.read(|cx| {
            let quit = cx.global::<Router>().quit.as_ref().unwrap();
            assert_eq!(quit.stage, QuitStage::Saving);
            assert_eq!(quit.active_save, Some(2));
            assert!(quit.closing.is_empty());
        });
        actor.shutdown();
    }

    #[test]
    fn a_conditional_close_mismatch_requeues_the_window_for_a_prompt() {
        let mut tracker = QuitDecisionTracker::start([10]);
        assert_eq!(
            tracker.decide(10, QuitDecision::DontSave, revision(1, 3)),
            DecisionProgress::Ready
        );
        let mut quit = QuitState {
            tracker,
            stage: QuitStage::Closing,
            saves: VecDeque::new(),
            active_save: None,
            closing: HashSet::new(),
            token: 0,
        };

        assert!(quit.reopen_decision(10));
        assert_eq!(quit.stage, QuitStage::Collecting);
        assert_eq!(quit.tracker.pending.front().copied(), Some(10));
        assert!(!quit.tracker.decisions.contains_key(&10));
    }

    #[test]
    fn invalidating_a_window_removes_its_outstanding_quit_decision() {
        let mut tracker = QuitDecisionTracker::start([10, 20]);
        assert_eq!(tracker.invalidate(30), None);
        assert_eq!(tracker.invalidate(10), Some(DecisionProgress::Waiting));
        assert_eq!(tracker.pending.front().copied(), Some(20));
        assert_eq!(
            tracker.decide(20, QuitDecision::DontSave, revision(2, 4)),
            DecisionProgress::Ready
        );

        let mut tracker = QuitDecisionTracker::start([10]);
        assert_eq!(
            tracker.decide(10, QuitDecision::DontSave, revision(1, 3)),
            DecisionProgress::Ready
        );
        assert_eq!(tracker.invalidate(10), Some(DecisionProgress::Ready));
        assert!(tracker.decisions.is_empty());
    }

    #[test]
    fn routing_identity_is_behind_the_project_window_interface() {
        let source = include_str!("routing.rs");
        let start = source.find("struct WindowEntry").unwrap();
        let end = source[start..]
            .find(
                "
}
",
            )
            .unwrap()
            + start;
        let declaration = &source[start..end];
        assert!(declaration.contains("project: Box<dyn ProjectWindow>"));
        assert!(!declaration.contains("WeakEntity<Editor>"));
        let route_start = source.find("fn route_open").unwrap();
        let route_signature =
            &source[route_start..source[route_start..].find(')').unwrap() + route_start];
        assert!(!route_signature.contains("WeakEntity<Editor>"));
    }

    #[test]
    fn stored_geometry_maps_exactly_to_creation_bounds() {
        let fallback = Bounds {
            origin: gpui::point(px(1.), px(2.)),
            size: size(px(3.), px(4.)),
        };
        let displays = [session_store::DisplayFrame {
            x: 0.,
            y: 0.,
            width: 1920.,
            height: 1080.,
        }];
        let geometry = session_store::StoredWindowGeometry {
            x: Some(120.5),
            y: Some(80.25),
            width: 900.,
            height: 640.,
            fullscreen: false,
            maximized: false,
        };
        let WindowBounds::Windowed(frame) =
            restored_window_bounds(Some(geometry), fallback, &displays)
        else {
            panic!("windowed geometry stays windowed");
        };
        assert_eq!(frame.origin.x, px(120.5));
        assert_eq!(frame.origin.y, px(80.25));
        assert_eq!(frame.size.width, px(900.));
        assert_eq!(frame.size.height, px(640.));

        let geometry = session_store::StoredWindowGeometry {
            fullscreen: true,
            ..geometry
        };
        let WindowBounds::Fullscreen(frame) =
            restored_window_bounds(Some(geometry), fallback, &displays)
        else {
            panic!("fullscreen geometry restores fullscreen with its windowed frame");
        };
        assert_eq!(frame.size.width, px(900.));
        assert_eq!(frame.size.height, px(640.));

        let positionless = session_store::StoredWindowGeometry {
            x: None,
            y: None,
            ..geometry
        };
        let WindowBounds::Fullscreen(frame) =
            restored_window_bounds(Some(positionless), fallback, &displays)
        else {
            panic!("positionless fullscreen geometry still restores size and mode");
        };
        assert_eq!(frame.origin, fallback.origin);
        assert_eq!(frame.size.width, px(900.));
        assert_eq!(frame.size.height, px(640.));
    }
}
