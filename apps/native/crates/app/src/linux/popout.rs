//! Linux popout viewer window. It is presentation-only: the composition output
//! comes from the same runtime frame as the main viewer, while commands and
//! selection editing remain in the project window.
use super::viewer::{LinuxViewerSurface, Overlay};
use crate::seams::window::{
    ShellWindow, ShellWindowCapabilities, TabGroupState, WindowGeometry, WindowRef,
};
use gpui::{prelude::*, *};
use gpui_wgpu::wgpu;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

pub(super) struct Popout {
    pub surface: LinuxViewerSurface,
    pub shell: LinuxPopoutShellWindow,
}

#[derive(Clone)]
pub(super) struct LinuxPopoutShellWindow {
    handle: AnyWindowHandle,
    key: u64,
    state: Rc<RefCell<PopoutWindowState>>,
}

#[derive(Clone)]
struct PopoutWindowState {
    geometry: WindowGeometry,
    title: String,
    visible: bool,
    maximized: bool,
    scale: f32,
}

impl LinuxPopoutShellWindow {
    fn new(
        handle: AnyWindowHandle,
        geometry: WindowGeometry,
        title: String,
        maximized: bool,
        scale: f32,
    ) -> Self {
        let key = handle.window_id().as_u64();
        Self {
            handle,
            key,
            state: Rc::new(RefCell::new(PopoutWindowState {
                geometry,
                title,
                visible: true,
                maximized,
                scale,
            })),
        }
    }

    fn note(&self, window: &Window) {
        let scale = window.scale_factor();
        let geometry = match window.window_bounds() {
            WindowBounds::Windowed(frame) => WindowGeometry {
                frame,
                fullscreen: false,
            },
            WindowBounds::Fullscreen(frame) => WindowGeometry {
                frame,
                fullscreen: true,
            },
            WindowBounds::Maximized(frame) => WindowGeometry {
                frame,
                fullscreen: false,
            },
        };
        let maximized = matches!(window.window_bounds(), WindowBounds::Maximized(_));
        let mut state = self.state.borrow_mut();
        state.geometry = geometry;
        state.maximized = maximized;
        state.scale = scale;
    }

    pub(super) fn stored_geometry(&self) -> super::session_store::StoredWindowGeometry {
        let geometry = self.state.borrow().geometry;
        // Wayland truthfully hides top-level position. X11 exposes it through
        // the frame, so only persist a position the platform can mean.
        let positioned = std::env::var_os("WAYLAND_DISPLAY").is_none();
        super::session_store::StoredWindowGeometry {
            x: positioned.then(|| f32::from(geometry.frame.origin.x) as f64),
            y: positioned.then(|| f32::from(geometry.frame.origin.y) as f64),
            width: f32::from(geometry.frame.size.width) as f64,
            height: f32::from(geometry.frame.size.height) as f64,
            fullscreen: geometry.fullscreen,
            maximized: self.state.borrow().maximized,
        }
    }
}

impl ShellWindow for LinuxPopoutShellWindow {
    fn window_ref(&self) -> WindowRef {
        WindowRef::new(self.key)
    }

    fn capabilities(&self) -> ShellWindowCapabilities {
        ShellWindowCapabilities {
            os_tab_groups: false,
        }
    }

    fn geometry(&self) -> WindowGeometry {
        self.state.borrow().geometry
    }

    fn title(&self) -> String {
        self.state.borrow().title.clone()
    }

    fn set_title(&mut self, title: &str, _: Option<&str>) {
        self.state.borrow_mut().title = title.to_owned();
        // GPUI window title mutation needs an App context, which the seam
        // method does not carry. Popout titles are fixed at construction, so
        // the truthful portable state is still the cached title above.
    }

    fn is_key(&self) -> bool {
        false
    }

    fn is_visible(&self) -> bool {
        self.state.borrow().visible
    }

    fn scale_factor(&self) -> f32 {
        self.state.borrow().scale
    }

    fn activate(&self, cx: &mut App) {
        let _ = self.handle.update(cx, |_, window, _| window.activate());
    }

    fn request_close(&self, cx: &mut App) {
        let _ = self
            .handle
            .update(cx, |_, window, _| window.remove_window());
    }

    fn tab_group(&self) -> Option<TabGroupState> {
        None
    }

    fn top_modal(&self) -> Option<crate::seams::window::ModalId> {
        None
    }
}

/// Centered composition placement inside the popout, in window points. This
/// mirrors the main canvas fit math but intentionally has no zoom or pan:
/// macOS popouts are presentation surfaces, not a second editor viewport.
pub(super) fn fitted_frame(
    bounds: Bounds<Pixels>,
    composition: [f64; 2],
) -> Option<crate::gizmo::ViewFrame> {
    let [width, height] = composition;
    let view_width = f32::from(bounds.size.width) as f64;
    let view_height = f32::from(bounds.size.height) as f64;
    if width <= 0. || height <= 0. || view_width <= 0. || view_height <= 0. {
        return None;
    }
    let scale = (view_width / width).min(view_height / height);
    let size = [width, height];
    let origin = point(
        bounds.origin.x + px(((view_width - width * scale) / 2.) as f32),
        bounds.origin.y + px(((view_height - height * scale) / 2.) as f32),
    );
    Some(crate::gizmo::ViewFrame {
        origin,
        scale,
        size,
    })
}

struct OpenSpec {
    surface: LinuxViewerSurface,
    overlays: Rc<RefCell<Overlay>>,
    title: String,
    bounds: WindowBounds,
    parent: Option<AnyWindowHandle>,
    scale_factor: f32,
}

fn begin_open(
    editor: &mut super::Editor,
    parent: Option<AnyWindowHandle>,
    scale_factor: f32,
    cx: &mut Context<super::Editor>,
) -> Option<OpenSpec> {
    if editor.viewer.popout.is_some() || editor.viewer.model.is_none() {
        return None;
    }
    let model = editor.viewer.model.clone()?;
    let surface = LinuxViewerSurface::default();
    surface
        .set_output_mode(editor.viewer.surface.output_mode())
        .expect("the popout starts in Linux's implemented SDR mode");
    surface.set_static_overlay(editor.viewer.safe_areas, editor.viewer.guides);
    editor
        .viewer
        .surface_fanout
        .set_popout(Some(surface.clone()));
    let overlays = Rc::new(RefCell::new(Overlay::default()));
    let default_size = size(px(640.), px(360.));
    let default_bounds = Bounds::centered(None, default_size, cx);
    let project = model.stamp.project.clone();
    let title = format!("{} — Viewer", project);
    let geometry = editor
        .last_popout_geometry
        .or_else(|| {
            super::session_store::load(&editor.profile)
                .into_iter()
                .find(|record| {
                    let Some(destination) = editor
                        .published
                        .as_ref()
                        .and_then(|published| published.session.as_ref())
                        .map(|session| &session.destination)
                    else {
                        return false;
                    };
                    match (&record.project, destination) {
                        (
                            super::session_store::StoredProject::File { path },
                            pm_kernel::session::SessionDestination::File(current),
                        ) => {
                            super::project::absolute_file_path(path)
                                == super::project::absolute_file_path(current)
                        }
                        (
                            super::session_store::StoredProject::Library { id },
                            pm_kernel::session::SessionDestination::Library(current),
                        ) => id == current,
                        _ => false,
                    }
                })
                .and_then(|record| record.popout_geometry)
        })
        .unwrap_or(super::session_store::StoredWindowGeometry {
            x: None,
            y: None,
            width: 640.,
            height: 360.,
            fullscreen: false,
            maximized: false,
        });
    let displays: Vec<_> = cx
        .displays()
        .iter()
        .map(|display| {
            let bounds = display.visible_bounds();
            super::session_store::DisplayFrame {
                x: bounds.origin.x.into(),
                y: bounds.origin.y.into(),
                width: bounds.size.width.into(),
                height: bounds.size.height.into(),
            }
        })
        .collect();
    let bounds = super::routing::restored_window_bounds(Some(geometry), default_bounds, &displays);
    Some(OpenSpec {
        surface,
        overlays,
        title,
        bounds,
        parent,
        scale_factor,
    })
}

/// Open outside the editor entity lease. GPUI draws a new window synchronously
/// inside open_window; doing that inside an Editor update re-enters the entity
/// when the popout canvas first reads its owner.
pub(super) fn open_deferred(
    editor: Entity<super::Editor>,
    parent: Option<AnyWindowHandle>,
    scale_factor: f32,
    cx: &mut App,
) {
    let Some(spec) = editor.update(cx, |editor, cx| {
        begin_open(editor, parent, scale_factor, cx)
    }) else {
        return;
    };
    let weak = editor.downgrade();
    let options = WindowOptions {
        window_bounds: Some(spec.bounds),
        kind: WindowKind::Normal,
        parent: spec.parent,
        app_id: Some(pm_shell::linux::APP_ID.into()),
        ..Default::default()
    };
    let open_surface = spec.surface.clone();
    let open_overlays = spec.overlays.clone();
    let open_title = spec.title.clone();
    let observed_editor = editor.clone();
    let result = cx.open_window(options, move |window, cx| {
        window.set_window_title(&open_title);
        let close_owner = weak.clone();
        window.on_window_should_close(cx, move |_, cx| {
            let _ = close_owner.update(cx, |editor, cx| editor.close_popout(false, cx));
            true
        });
        cx.new(|cx| {
            cx.observe(&observed_editor, |_, _, cx| cx.notify())
                .detach();
            PopoutView {
                owner: weak.clone(),
                surface: open_surface,
                overlays: open_overlays,
                shell: None,
            }
        })
    });
    let _ = editor.update(cx, |editor, cx| match result {
        Ok(handle) => {
            let frame = match spec.bounds {
                WindowBounds::Windowed(frame) => WindowGeometry {
                    frame,
                    fullscreen: false,
                },
                WindowBounds::Fullscreen(frame) => WindowGeometry {
                    frame,
                    fullscreen: true,
                },
                WindowBounds::Maximized(frame) => WindowGeometry {
                    frame,
                    fullscreen: false,
                },
            };
            let maximized = matches!(spec.bounds, WindowBounds::Maximized(_));
            let shell = LinuxPopoutShellWindow::new(
                *handle,
                frame,
                spec.title,
                maximized,
                spec.scale_factor,
            );
            let _ = handle.update(cx, |view, _, _| view.install_shell(shell.clone()));
            editor.viewer.popout = Some(Popout {
                surface: spec.surface,
                shell,
            });
            editor.viewer.visibility.note_popout_paint();
            editor.sync_viewer_visibility(cx);
            editor.request_preview(cx);
        }
        Err(error) => {
            editor.viewer.surface_fanout.set_popout(None);
            spec.surface.close_surface();
            editor.message(format!("The popout viewer could not open: {error:#}"), cx);
        }
    });
}

pub(super) struct PopoutView {
    owner: WeakEntity<super::Editor>,
    surface: LinuxViewerSurface,
    overlays: Rc<RefCell<Overlay>>,
    shell: Option<LinuxPopoutShellWindow>,
}

impl PopoutView {
    pub(super) fn install_shell(&mut self, shell: LinuxPopoutShellWindow) {
        self.shell = Some(shell);
    }
}

impl Render for PopoutView {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(shell) = &self.shell {
            shell.note(window);
        }
        let owner = self.owner.clone();
        let surface = self.surface.clone();
        let overlays = self.overlays.clone();
        div()
            .size_full()
            .bg(rgb(pm_shell::scale().colors.viewer))
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let Some(editor) = owner.upgrade() else {
                            return None;
                        };
                        let view = editor.read(cx);
                        let was_visible = view.viewer.visibility.popout_visible(true);
                        view.viewer.visibility.note_popout_paint();
                        let scale = window.scale_factor();
                        let size_changed = Cell::new(false);
                        let picture = view.viewer.model.as_ref().and_then(|model| {
                            let frame =
                                fitted_frame(bounds, [model.size.width, model.size.height])?;
                            let requested = [
                                ((frame.size[0] * frame.scale) * f64::from(scale)).ceil() as u32,
                                ((frame.size[1] * frame.scale) * f64::from(scale)).ceil() as u32,
                            ];
                            size_changed.set(surface.requested_size() != Some(requested));
                            surface.set_requested_size(requested);
                            let (texture, presented) = surface.latest_texture::<wgpu::Texture>()?;
                            (view.viewer.validated_frame.as_ref() == Some(&presented))
                                .then_some(())?;
                            Some((frame, texture, view.preview_gpu.clone()))
                        });
                        if !was_visible || size_changed.get() {
                            cx.defer(move |cx| {
                                let _ = editor.update(cx, |editor, cx| {
                                    editor.sync_viewer_visibility(cx);
                                    editor.request_preview(cx);
                                });
                            });
                        }
                        picture.map(|picture| (picture, surface.static_lines()))
                    },
                    move |bounds, picture, window, _cx| {
                        window.paint_quad(PaintQuad::new(bounds).background(black()));
                        let Some(((frame, texture, gpu), static_lines)) = picture else {
                            return;
                        };
                        let rect = Bounds::new(
                            frame.origin,
                            size(
                                px((frame.size[0] * frame.scale) as f32),
                                px((frame.size[1] * frame.scale) as f32),
                            ),
                        );
                        let texture_size = size(
                            DevicePixels(texture.width() as i32),
                            DevicePixels(texture.height() as i32),
                        );
                        window.paint_surface(
                            rect,
                            SurfaceSource::Texture {
                                texture,
                                size: texture_size,
                            },
                        );
                        if let Some(gpu) = gpu {
                            overlays
                                .borrow_mut()
                                .set_overlay(Vec::new(), static_lines, false);
                            if let Some(texture) = overlays.borrow_mut().texture(
                                &gpu,
                                frame,
                                bounds,
                                window.scale_factor(),
                            ) {
                                let overlay_size = size(
                                    DevicePixels(texture.width() as i32),
                                    DevicePixels(texture.height() as i32),
                                );
                                window.paint_surface(
                                    bounds,
                                    SurfaceSource::Texture {
                                        texture,
                                        size: overlay_size,
                                    },
                                );
                            }
                        }
                    },
                )
                .size_full(),
            )
    }
}
