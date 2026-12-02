//! Linux presentation for the authored viewer chrome and shared canvas tools.
use super::Editor;
use crate::{
    gizmo::{GizmoSurface, Host, Navigate, PointKey, Tool, ViewFrame},
    gizmo_layer::{Mark, Placement, Shape},
    timeline_surface::EffectDrop,
};
use gpui::{prelude::*, *};
use gpui_wgpu::{WgpuContextHandle, wgpu};
use pm_engine_service::{
    OverlayLine,
    linux_viewer::overlay::{Primitive, Renderer},
};
use pm_kernel::{Caller, state::StateTransaction};
use pm_panel_viewerchrome::{
    Action, Effect, Navigation, Point as Pan, Size as Extent, ViewModel, Viewport,
};
use serde_json::Value;
use std::{cell::RefCell, rc::Rc, sync::Arc};

#[derive(Default)]
pub(super) struct Viewer {
    pub canvas: Option<Entity<Canvas>>,
    pub clock: Option<Entity<Timecode>>,
    pub model: Option<ViewModel>,
    pub stage: Bounds<Pixels>,
    pub tool: String,
    navigation: Option<Navigation>,
    save_navigation: Option<Task<()>>,
}

pub(super) fn mount(editor: &mut Editor, cx: &mut Context<Editor>) {
    let (Some(published), Some(host)) = (&editor.published, &editor.panels.host) else {
        return;
    };
    let tokens = host.borrow().tokens().clone();
    let owner = cx.entity().downgrade();
    let kernel = editor.kernel.clone();
    let project = published.project.clone();
    let overlays = Rc::new(RefCell::new(Overlay::default()));
    let canvas = cx.new(|cx| {
        let canvas = cx.entity().downgrade();
        let host = Rc::new(GizmoHost {
            owner: owner.clone(),
            canvas,
            overlays: overlays.clone(),
        });
        let gizmo = cx.new(|_| GizmoSurface::new(kernel, project, tokens, host));
        if let Some(owner) = owner.upgrade() {
            cx.observe(&owner, |_, _, cx| cx.notify()).detach();
        }
        Canvas {
            owner: owner.clone(),
            gizmo,
            overlays,
        }
    });
    let clock = cx.new(|cx| {
        if let Some(owner) = owner.upgrade() {
            cx.observe(&owner, |_, _, cx| cx.notify()).detach();
        }
        Timecode(owner.clone())
    });
    editor.viewer.canvas = Some(canvas);
    editor.viewer.clock = Some(clock);
    editor.refresh_gizmo(cx);
}

pub(super) struct Timecode(WeakEntity<Editor>);

impl Render for Timecode {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let timecode = self
            .0
            .upgrade()
            .map(|owner| {
                let editor = owner.read(cx);
                crate::timecode::timecode(editor.time, editor.timeline.index.fps)
            })
            .unwrap_or_default();
        div().child(timecode)
    }
}

pub(super) struct Canvas {
    owner: WeakEntity<Editor>,
    gizmo: Entity<GizmoSurface>,
    overlays: Rc<RefCell<Overlay>>,
}

impl Render for Canvas {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let owner = self.owner.clone();
        let overlays = self.overlays.clone();
        div()
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(rgb(pm_shell::scale().colors.viewer))
            .child(
                canvas(
                    move |bounds, _, cx| {
                        let Some(editor) = owner.upgrade() else {
                            return None;
                        };
                        let view = editor.read(cx);
                        let needs_stage = view.viewer.stage != bounds;
                        let picture = view.viewer.model.as_ref().and_then(|model| {
                            let frame = view.viewer.frame(model, bounds)?;
                            Some((frame, view.picture.clone(), view.preview_gpu.clone()))
                        });
                        if needs_stage {
                            cx.defer(move |cx| {
                                editor.update(cx, |editor, _| {
                                    if editor.viewer.stage != bounds {
                                        editor.viewer.stage = bounds;
                                        editor.publish_panels();
                                    }
                                })
                            });
                        }
                        picture
                    },
                    move |bounds, picture, window, _| {
                        let Some((frame, texture, gpu)) = picture else {
                            return;
                        };
                        let rect = Bounds::new(
                            frame.origin,
                            size(
                                px((frame.size[0] * frame.scale) as f32),
                                px((frame.size[1] * frame.scale) as f32),
                            ),
                        );
                        window.paint_quad(PaintQuad::new(rect).background(black()));
                        if let Some(texture) = texture {
                            let size = size(
                                DevicePixels(texture.width() as i32),
                                DevicePixels(texture.height() as i32),
                            );
                            window.paint_surface(rect, SurfaceSource::Texture { texture, size });
                        }
                        // Artifacts exported by the engine never see this pass.
                        if let Some(gpu) = gpu
                            && let Some(texture) =
                                overlays
                                    .borrow_mut()
                                    .texture(&gpu, bounds, window.scale_factor())
                        {
                            let size = size(
                                DevicePixels(texture.width() as i32),
                                DevicePixels(texture.height() as i32),
                            );
                            window.paint_surface(bounds, SurfaceSource::Texture { texture, size });
                        }
                    },
                )
                .size_full(),
            )
            .child(div().absolute().inset_0().child(self.gizmo.clone()))
    }
}

#[derive(Default)]
struct Overlay {
    lines: Vec<OverlayLine>,
    marks: Vec<Mark>,
    placement: Option<Placement>,
    cached: Option<Arc<wgpu::Texture>>,
    gpu: Option<WgpuContextHandle>,
    renderer: Option<Renderer>,
    size: [u32; 2],
    scale: f32,
    dirty: bool,
}

impl Overlay {
    fn texture(
        &mut self,
        gpu: &WgpuContextHandle,
        bounds: Bounds<Pixels>,
        scale: f32,
    ) -> Option<Arc<wgpu::Texture>> {
        let at = self.placement?;
        if self.lines.is_empty() && self.marks.is_empty() {
            self.cached = None;
            return None;
        }
        let size = [f32::from(bounds.size.width), f32::from(bounds.size.height)]
            .map(|points| (points * scale).round() as u32);
        if self.gpu.as_ref().is_none_or(|old| !old.is_same_device(gpu)) {
            self.gpu = Some(gpu.clone());
            self.renderer = Some(Renderer::new(gpu.device()));
            self.dirty = true;
        }
        if self.dirty || self.size != size || self.scale != scale {
            self.dirty = false;
            self.size = size;
            self.scale = scale;
            let place = |[x, y]: [f32; 2]| {
                [
                    (at.origin[0] as f32 + x * at.size[0] as f32) * scale,
                    (at.origin[1] as f32 + y * at.size[1] as f32) * scale,
                ]
            };
            let marks = |under| {
                self.marks
                    .iter()
                    .filter(move |m| m.under == under)
                    .map(|mark| {
                        let center = place(mark.at);
                        let stroke = mark.stroke.unwrap_or_default();
                        let fill = mark.fill.unwrap_or_default();
                        let width = mark.width * scale;
                        match mark.shape {
                            Shape::Square | Shape::Circle => Primitive::Mark {
                                center,
                                radius: mark.size * scale / 2.,
                                circle: mark.shape == Shape::Circle,
                                fill,
                                stroke,
                                width,
                            },
                            Shape::To(to) => Primitive::Line {
                                from: center,
                                to: place(to),
                                width,
                                color: stroke,
                            },
                            Shape::Arrow(direction) => Primitive::Arrow {
                                tip: center,
                                direction,
                                length: mark.size * scale,
                                color: fill,
                            },
                        }
                    })
            };
            let lines = self.lines.iter().map(|line| {
                let [x1, y1, x2, y2] = line.ends;
                Primitive::Line {
                    from: place([x1, y1]),
                    to: place([x2, y2]),
                    width: scale,
                    color: line.color,
                }
            });
            self.cached = self.renderer.as_mut()?.render(
                gpu.device(),
                gpu.queue(),
                size,
                marks(true).chain(lines).chain(marks(false)),
            );
        }
        self.cached.clone()
    }
}

struct GizmoHost {
    owner: WeakEntity<Editor>,
    canvas: WeakEntity<Canvas>,
    overlays: Rc<RefCell<Overlay>>,
}

impl Host for GizmoHost {
    fn time(&self, cx: &App) -> f64 {
        self.owner.upgrade().map_or(0., |e| e.read(cx).time)
    }
    fn playing(&self, cx: &App) -> bool {
        self.owner
            .upgrade()
            .is_some_and(|e| e.read(cx).playing.is_some())
    }
    fn frame(&self, bounds: Bounds<Pixels>, cx: &App) -> Option<ViewFrame> {
        let owner = self.owner.upgrade()?;
        let editor = owner.read(cx);
        editor.viewer.frame(editor.viewer.model.as_ref()?, bounds)
    }
    fn tool(&self, cx: &App) -> Tool {
        self.owner
            .upgrade()
            .and_then(|e| tool(&e.read(cx).viewer.tool))
            .unwrap_or(Tool::Select)
    }
    fn overlay(&self, lines: Vec<OverlayLine>, at: Option<Placement>, cx: &mut App) {
        let mut overlay = self.overlays.borrow_mut();
        if overlay.lines != lines || overlay.placement != at {
            overlay.lines = lines;
            overlay.placement = at;
            overlay.dirty = true;
        }
        if overlay.dirty {
            let canvas = self.canvas.clone();
            cx.defer(move |cx| {
                let _ = canvas.update(cx, |_, cx| cx.notify());
            });
        }
    }
    fn marks(&self, marks: Vec<Mark>, _: &mut App) {
        let mut overlay = self.overlays.borrow_mut();
        if overlay.marks != marks {
            overlay.marks = marks;
            overlay.dirty = true;
        }
    }
    fn navigate(&self, change: Navigate, cx: &mut App) {
        let _ = self
            .owner
            .update(cx, |editor, cx| editor.navigate_viewer(change, cx));
    }
    fn focus_canvas(&self, window: &mut Window, cx: &mut App) {
        window.blur(cx);
        if let Some(editor) = self.owner.upgrade()
            && let Some(host) = &editor.read(cx).panels.host
        {
            host.borrow_mut().focus_canvas();
        }
    }
    fn layer_menu(&self, layer: Option<String>, window: &mut Window, cx: &mut App) {
        use pm_shell::MenuEntry;
        let at = window.mouse_position();
        let _ = self.owner.update(cx, |editor, cx| {
            let Some(host) = &editor.panels.host else {
                return;
            };
            let mut entries = vec![MenuEntry::item("Fit Composition", "fitComposition")];
            if layer.is_some() {
                entries.push(MenuEntry::item("Delete Layer", "delete"));
            }
            host.borrow()
                .context_menu(&entries, f32::from(at.x), f32::from(at.y));
            cx.notify();
        });
    }
    fn report(&self, message: String, cx: &mut App) {
        let _ = self
            .owner
            .update(cx, |editor, cx| editor.message(message, cx));
    }
    fn pause(&self, cx: &mut App) {
        let _ = self.owner.update(cx, |editor, cx| {
            if editor.playing.is_some() {
                editor.seek(editor.time, cx);
            }
        });
    }
    fn command(&self, name: &str, cx: &mut App) {
        let _ = self.owner.update(cx, |editor, cx| {
            editor.viewer_command(name, cx);
        });
    }
    fn drop_project_svg(&self, alt: bool, _: Option<[f64; 2]>, cx: &mut App) {
        let _ = self.owner.update(cx, |editor, cx| {
            editor.place_project_drag(editor.time, Some(0), alt, cx)
        });
    }
    fn drop_files(&self, paths: Vec<std::path::PathBuf>, _: bool, cx: &mut App) {
        let _ = self.owner.update(cx, |editor, cx| {
            if let Some(path) = paths.first() {
                editor.drop_file(path, cx);
            }
        });
    }
    fn drop_effect(&self, drop: EffectDrop, cx: &mut App) {
        let _ = self
            .owner
            .update(cx, |editor, cx| editor.drop_timeline_effect(drop, cx));
    }
    fn open_composition(&self, id: String, cx: &mut App) {
        let _ = self
            .owner
            .update(cx, |editor, cx| editor.open_composition(id, cx));
    }
    fn reveal_in_timeline(&self, layer: &str, cx: &mut App) {
        if let Some(editor) = self.owner.upgrade()
            && let Some(timeline) = editor.read(cx).timeline_surface.clone()
        {
            timeline.update(cx, |timeline, cx| {
                timeline.scroll_to_layer(layer.to_owned(), cx)
            });
        }
    }
    fn effect_visible(&self, layer: &str, effect: &str, cx: &App) -> Option<bool> {
        let editor = self.owner.upgrade()?;
        editor.read(cx).effect_visible(layer, effect)
    }
}

fn tool(id: &str) -> Option<Tool> {
    Some(match id {
        "toolSelect" => Tool::Select,
        "toolHand" => Tool::Hand,
        "toolZoom" => Tool::Zoom,
        "toolRotate" => Tool::Rotate,
        "toolAnchor" => Tool::Anchor,
        "toolShape" => Tool::Shape,
        "toolPen" => Tool::Pen,
        "toolEditPoints" => Tool::EditPoints,
        "toolBend" => Tool::Bend,
        "toolCut" => Tool::Cut,
        _ => return None,
    })
}

impl Viewer {
    fn viewport(&self, model: &ViewModel, bounds: Bounds<Pixels>) -> Option<Viewport> {
        let stage = Extent {
            width: f64::from(bounds.size.width),
            height: f64::from(bounds.size.height),
        };
        let inset = f64::from(pm_shell::scale().metrics.inset);
        model
            .viewport(
                stage,
                if stage.width.min(stage.height) > 2. * inset {
                    inset
                } else {
                    0.
                },
            )
            .ok()
    }

    fn frame(&self, model: &ViewModel, bounds: Bounds<Pixels>) -> Option<ViewFrame> {
        let viewport = self.viewport(model, bounds)?;
        let navigation = self.navigation.unwrap_or(model.chrome.navigation);
        let origin = navigation.origin(viewport).ok()?;
        Some(ViewFrame {
            origin: bounds.origin + point(px(origin.x as f32), px(origin.y as f32)),
            scale: navigation.shown(viewport).ok()?,
            size: [model.size.width, model.size.height],
        })
    }
}

impl Editor {
    pub(super) fn vector_command(
        &mut self,
        name: &str,
        args: &[Value],
        cx: &mut Context<Self>,
    ) -> bool {
        let pen = self.viewer.tool == "toolPen";
        let points = matches!(
            self.viewer.tool.as_str(),
            "toolEditPoints" | "toolBend" | "toolCut"
        );
        if !pen && !points {
            return false;
        }
        let Some(canvas) = &self.viewer.canvas else {
            return false;
        };
        let gizmo = canvas.read(cx).gizmo.clone();
        let step = || args.first().and_then(Value::as_i64).unwrap_or(1).signum();
        let action = match name {
            "vector.stepPoint" if points => Some(PointKey::Step(step())),
            "vector.keyPath" if points => Some(PointKey::Key),
            "vector.jumpKey" if points => Some(PointKey::Jump(step())),
            "vector.ghosts" if points => Some(PointKey::Ghosts),
            "undo" | "contextUndo" if pen && gizmo.read(cx).pen_drawing() => Some(PointKey::Undo),
            _ => None,
        };
        if let Some(action) = action {
            cx.defer(move |cx| gizmo.update(cx, |gizmo, cx| gizmo.point_key(action, cx)));
            return true;
        }
        match name {
            "vector.enter" | "vector.escape" if pen => {
                let edit = name == "vector.enter";
                cx.defer(move |cx| gizmo.update(cx, |gizmo, cx| gizmo.finish_pen(edit, cx)));
                true
            }
            "vector.escape" if points => {
                cx.defer(move |cx| {
                    gizmo.update(cx, |gizmo, cx| {
                        gizmo.cancel(cx);
                    })
                });
                self.viewer_command("toolSelect", cx)
            }
            _ => false,
        }
    }

    pub(super) fn refresh_gizmo(&self, cx: &mut Context<Self>) {
        let (Some(canvas), Some(model)) = (&self.viewer.canvas, &self.viewer.model) else {
            return;
        };
        let gizmo = canvas.read(cx).gizmo.clone();
        let controls = model.chrome.show_controls;
        cx.defer(move |cx| {
            gizmo.update(cx, |gizmo, cx| {
                if gizmo.controls() != controls {
                    gizmo.toggle_controls(cx);
                }
                gizmo.refresh(cx);
            })
        });
    }

    pub(super) fn viewer_available(&self, name: &str) -> bool {
        self.viewer.canvas.is_some()
            && (tool(name).is_some()
                || matches!(
                    name,
                    "viewer.fit"
                        | "fitComposition"
                        | "fitView"
                        | "actualSize"
                        | "viewer.zoom200"
                        | "zoomIn"
                        | "zoomOut"
                        | "viewer.zoom.in"
                        | "viewer.zoom.out"
                        | "toggleLayerControls"
                ))
    }

    pub(super) fn viewer_command(&mut self, name: &str, cx: &mut Context<Self>) -> bool {
        if !self.viewer_available(name) {
            return false;
        }
        if tool(name).is_some() {
            self.viewer.tool = name.to_owned();
            self.refresh_gizmo(cx);
            cx.notify();
            return true;
        }
        let Some(model) = self.viewer.model.as_ref() else {
            return false;
        };
        let action = match name {
            "viewer.fit" | "fitComposition" | "fitView" => Action::Fit,
            "actualSize" => Action::SetZoom(1.),
            "viewer.zoom200" => Action::SetZoom(2.),
            "toggleLayerControls" => Action::ToggleControls,
            _ => {
                let Some(viewport) = self.viewer.viewport(model, self.viewer.stage) else {
                    return false;
                };
                let factor = if matches!(name, "zoomIn" | "viewer.zoom.in") {
                    1.25
                } else {
                    0.8
                };
                Action::ZoomBy(factor, viewport)
            }
        };
        if name == "fitView"
            && let Some(timeline) = self.timeline_surface.clone()
        {
            cx.defer(move |cx| timeline.update(cx, |timeline, cx| timeline.fit_time(cx)));
        }
        self.apply_viewer(action, cx);
        true
    }

    fn navigate_viewer(&mut self, change: Navigate, cx: &mut Context<Self>) {
        let Some(model) = &self.viewer.model else {
            return;
        };
        let stage = self.viewer.stage;
        let Some(viewport) = self.viewer.viewport(model, stage) else {
            return;
        };
        let nav = self.viewer.navigation.unwrap_or(model.chrome.navigation);
        let next = match change {
            Navigate::Pan(delta) => nav.pan_by(
                viewport,
                Pan {
                    x: delta.x.into(),
                    y: delta.y.into(),
                },
            ),
            Navigate::Zoom { factor, at } => {
                let at = at - stage.origin;
                nav.zoom_at(
                    viewport,
                    Pan {
                        x: at.x.into(),
                        y: at.y.into(),
                    },
                    factor,
                )
            }
        };
        let Ok(next) = next else { return };
        self.viewer.navigation = Some(next);
        self.viewer.save_navigation = Some(cx.spawn(async move |editor, cx| {
            cx.background_executor()
                .timer(crate::gizmo::NAVIGATION_IDLE)
                .await;
            let _ = editor.update(cx, |editor, cx| {
                editor.apply_viewer(Action::Navigate(next), cx)
            });
        }));
        cx.notify();
    }

    fn apply_viewer(&mut self, action: Action, cx: &mut Context<Self>) {
        let Some(model) = &self.viewer.model else {
            return;
        };
        let Ok(plan) = model.plan(action, Caller::native()) else {
            return;
        };
        if let Effect::State(transaction) = plan.effect {
            self.commit_viewer_state(transaction, cx);
        }
    }

    fn commit_viewer_state(&mut self, transaction: StateTransaction, cx: &mut Context<Self>) {
        let pending = self.kernel.state_transaction(transaction);
        let document = self.published.as_ref().map(|p| p.snapshot.doc_id);
        let navigation = self.viewer.navigation;
        cx.spawn(async move |this, cx| {
            let result = pending.await;
            let _ = this.update(cx, |editor, cx| {
                if editor.published.as_ref().map(|p| p.snapshot.doc_id) != document {
                    return;
                }
                if editor.viewer.navigation == navigation {
                    editor.viewer.navigation = None;
                }
                if let Some(Err(error)) = result {
                    editor.message(error.to_string(), cx);
                }
                editor.refresh(cx);
                editor.refresh_gizmo(cx);
                cx.notify();
            });
        })
        .detach();
    }
}
