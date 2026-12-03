//! Linux project-window routing: one instance, one project per window.
use super::{Editor, audio, project, session_store, workspace};
use gpui::{
    AnyWindowHandle, App, Bounds, WeakEntity, Window, WindowBounds, WindowId, WindowOptions, px,
    size,
};
use pm_kernel::{KernelHandle, session::SessionSource};
use std::path::PathBuf;

#[derive(Clone)]
struct WindowEntry {
    handle: AnyWindowHandle,
    editor: WeakEntity<Editor>,
}

pub struct Router {
    kernel: KernelHandle,
    profile: PathBuf,
    fonts: pm_render::text::host::RenderFonts,
    audio: audio::Audio,
    windows: Vec<WindowEntry>,
    quitting: bool,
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
            quitting: false,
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
    Ok(())
}

pub fn activate_any(cx: &mut App) {
    if let Some(entry) = cx
        .try_global::<Router>()
        .and_then(|router| router.windows.first().cloned())
    {
        let _ = entry.handle.update(cx, |_, window, _| window.activate());
    }
}

pub fn open_external(path: PathBuf, cx: &mut App) {
    let id = project::stable_file_id(&path);
    let entries = cx.global::<Router>().windows.clone();
    let mut empty = None;
    for entry in entries {
        let Some(editor) = entry.editor.upgrade() else {
            continue;
        };
        let (same, is_empty) = {
            let editor = editor.read(cx);
            let same = editor
                .session
                .as_ref()
                .is_some_and(|session| session.project == id)
                || editor.opening_project.as_deref() == Some(id.as_str())
                || editor
                    .published
                    .as_ref()
                    .and_then(|published| published.path.as_ref())
                    .is_some_and(|open| project::stable_file_id(open) == id);
            (
                same,
                editor.session.is_none() && !editor.busy && !editor.closing && !editor.opening,
            )
        };
        if same {
            let _ = entry.handle.update(cx, |_, window, _| window.activate());
            return;
        }
        if is_empty && empty.is_none() {
            empty = Some((entry, editor));
        }
    }
    if let Some((entry, editor)) = empty {
        let source = SessionSource::File(path);
        let _ = editor.update(cx, |editor, cx| editor.open(source, cx));
        let _ = entry.handle.update(cx, |_, window, _| window.activate());
    } else {
        if let Err(error) = open_window(Some(SessionSource::File(path)), cx) {
            eprintln!("powermove: could not open project window: {error:#}");
        }
    }
}

pub fn open_from_editor(
    _editor: &mut Editor,
    source: SessionSource,
    cx: &mut gpui::Context<Editor>,
) {
    let entity = cx.entity().downgrade();
    cx.defer(move |cx| open_from_editor_deferred(entity, source, cx));
}

fn open_from_editor_deferred(entity: WeakEntity<Editor>, source: SessionSource, cx: &mut App) {
    if let SessionSource::Library { project, .. } = &source {
        let entries = cx
            .try_global::<Router>()
            .map(|router| router.windows.clone())
            .unwrap_or_default();
        for entry in entries {
            let Some(window_editor) = entry.editor.upgrade() else {
                continue;
            };
            if window_editor.read(cx).opening_project.as_deref() == Some(project.as_str())
                || window_editor
                    .read(cx)
                    .published
                    .as_ref()
                    .is_some_and(|published| published.project == *project)
            {
                let _ = entry.handle.update(cx, |_, window, _| window.activate());
                return;
            }
        }
    }
    let mut new_window = false;
    let mut open_error = None;
    let updated = entity.update(cx, |editor, cx| {
        if editor.session.is_none() && !editor.busy && !editor.closing && !editor.opening {
            editor.open(source.clone(), cx);
        } else {
            new_window = true;
        }
    });
    if updated.is_err() {
        new_window = true;
    }
    if new_window {
        if let Err(error) = open_window(Some(source), cx) {
            open_error = Some(error);
        }
    }
    if let Some(error) = open_error {
        let _ = entity.update(cx, |editor, cx| {
            editor.message(format!("Could not open a project window: {error:#}"), cx)
        });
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

pub fn open_window(source: Option<SessionSource>, cx: &mut App) -> anyhow::Result<()> {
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
    cx.global_mut::<Router>().windows.push(WindowEntry {
        handle: window.into(),
        editor: weak,
    });
    Ok(())
}

pub fn window_closed(id: WindowId, cx: &mut App) {
    if cx.try_global::<Router>().is_none() {
        return;
    }
    let router = cx.global_mut::<Router>();
    if let Some(index) = router
        .windows
        .iter()
        .position(|entry| entry.handle.window_id() == id)
    {
        router.windows.remove(index);
    }
    let quitting = router.quitting;
    if !quitting {
        persist_windows(cx);
    } else {
        continue_quit(cx);
    }
}

pub fn request_quit(cx: &mut App) {
    if cx.try_global::<Router>().is_none() {
        cx.quit();
        return;
    }
    if cx.global::<Router>().quitting {
        return;
    }
    cx.global_mut::<Router>().quitting = true;
    continue_quit(cx);
}

fn continue_quit(cx: &mut App) {
    loop {
        let entry = cx
            .try_global::<Router>()
            .and_then(|router| router.windows.first().cloned());
        let Some(entry) = entry else {
            cx.quit();
            return;
        };
        let Some(editor) = entry.editor.upgrade() else {
            forget(entry.handle, cx);
            continue;
        };
        let updated = entry.handle.update(cx, |_, window, cx| {
            editor.update(cx, |editor, cx| {
                editor.request_close(super::CloseIntent::Quit, window, cx)
            })
        });
        if updated.is_err() {
            forget(entry.handle, cx);
            continue;
        }
        return;
    }
}

pub fn close_aborted(intent: super::CloseIntent, cx: &mut App) {
    if intent == super::CloseIntent::Quit && cx.try_global::<Router>().is_some() {
        cx.global_mut::<Router>().quitting = false;
        cx.defer(persist_windows);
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

pub fn persist_windows(cx: &mut App) {
    let Some((profile, entries, quitting)) = cx.try_global::<Router>().map(|router| {
        (
            router.profile.clone(),
            router.windows.clone(),
            router.quitting,
        )
    }) else {
        return;
    };
    if quitting {
        return;
    }
    let mut windows = Vec::new();
    for entry in entries {
        if let Some(editor) = entry.editor.upgrade()
            && let Some(record) = editor.read(cx).stored_project()
        {
            windows.push(record);
        }
    }
    if let Err(error) = session_store::save(&profile, &windows) {
        eprintln!("powermove: could not persist window session: {error:#}");
    }
}
