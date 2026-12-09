use super::{Destination, Editor, Pick};
use gpui::{
    AnyElement, Bounds, ClickEvent, Context, DevicePixels, Div, ElementId, ExternalPaths,
    IntoElement, MouseButton, MouseDownEvent, ObjectFit, PaintQuad, Render, Role, SharedString,
    Stateful, SurfaceSource, Window, black, canvas, div, point, prelude::*, px, relative, rgb,
    size,
};
use pm_panel_inspector::PropertyId;
use pm_panel_timeline::property_label;

const TRACK_LABEL_WIDTH: f32 = 214.;
const INSPECTOR_WIDTH: f32 = 300.;

fn design() -> &'static pm_design::Tokens {
    pm_shell::scale()
}

fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    enabled: bool,
    cx: &Context<Editor>,
    click: impl Fn(&mut Editor, &ClickEvent, &mut Window, &mut Context<Editor>) + 'static,
) -> Stateful<Div> {
    let tokens = design();
    let label = label.into();
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .flex()
        .items_center()
        .justify_center()
        .h(px(29.))
        .px(px(tokens.space.md))
        .rounded(px(tokens.radius.md))
        .bg(rgb(tokens.colors.fill))
        .text_size(px(12.))
        .text_color(rgb(if enabled {
            tokens.colors.text
        } else {
            tokens.colors.muted
        }))
        .child(label)
        .when(enabled, |button| {
            button
                .cursor_pointer()
                .focusable()
                .tab_stop(true)
                .hover_style(|style| style.bg(rgb(tokens.colors.fill_strong)))
                .focus_visible_style(|style| style.bg(rgb(tokens.colors.selected_fill)))
                .on_click(cx.listener(click))
        })
}

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_preview_device(window, cx);
        let tokens = design();
        let active = self.published.is_some();
        let can_work = self.ready && !self.busy;
        let name = self
            .published
            .as_ref()
            .and_then(|p| p.snapshot.root())
            .and_then(|root| root.get("name"))
            .and_then(|name| match name.kind() {
                pm_model::NodeKind::String(name) => Some(name.to_string_lossy()),
                _ => None,
            })
            .unwrap_or_else(|| "Powermove".into());
        let dirty = self.published.as_ref().is_some_and(|p| p.dirty);
        let status = self
            .preview_error
            .as_deref()
            .filter(|_| self.status.is_empty())
            .unwrap_or(&self.status)
            .to_owned();
        let toolbar = div()
            .flex()
            .items_center()
            .gap(px(tokens.space.sm))
            .p(px(tokens.space.md))
            .border_b_1()
            .border_color(rgb(tokens.colors.hairline))
            .child(
                div()
                    .flex_1()
                    .min_w(px(70.))
                    .truncate()
                    .text_size(px(15.))
                    .child(if dirty { format!("{name} •") } else { name }),
            )
            .child(button(
                "new",
                "New",
                can_work,
                cx,
                |editor, _, window, cx| editor.show_new_project(window, cx),
            ))
            .child(button(
                "open",
                "Open…",
                can_work,
                cx,
                |editor, _, _, cx| editor.pick(Pick::Project, cx),
            ))
            .child(button(
                "save",
                "Save",
                active && can_work,
                cx,
                |editor, _, _, cx| editor.choose_destination(Destination::Project, cx),
            ))
            .child(button(
                "import",
                "Import…",
                active && can_work,
                cx,
                |editor, _, _, cx| editor.pick(Pick::Media, cx),
            ))
            .child(button(
                "export",
                "Export…",
                active && can_work,
                cx,
                |editor, _, _, cx| editor.choose_destination(Destination::Export, cx),
            ));
        div()
            .id("linux-editor")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .capture_key_up(cx.listener(|editor, event: &gpui::KeyUpEvent, _, cx| {
                editor.nudge_key_up(&event.keystroke.key, cx);
            }))
            .on_drop(cx.listener(|editor, paths: &ExternalPaths, _, cx| {
                if let Some(path) = paths.paths().first() {
                    editor.drop_file(path, cx);
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(tokens.colors.window))
            .text_color(rgb(tokens.colors.text))
            .child(self.menu_bar.clone())
            .child(toolbar)
            .child(if active {
                self.workspace(cx)
            } else {
                self.home_view(false, cx)
            })
            .when_some(
                self.sheet_host.modal_element_for(&self.window_ref()),
                |root, modal| root.child(modal),
            )
            .when_some(self.action_toast.clone(), |root, toast| root.child(toast))
            .when_some(self.project_preview_element(cx), |root, preview| {
                root.child(preview)
            })
            .when(!status.is_empty(), |root| {
                root.child(
                    div()
                        .px(px(tokens.space.md))
                        .py(px(tokens.space.sm))
                        .border_t_1()
                        .border_color(rgb(tokens.colors.hairline))
                        .text_size(px(12.))
                        .text_color(rgb(tokens.colors.secondary))
                        .child(status),
                )
            })
    }
}

impl Editor {
    pub(super) fn home_view(&self, hosted: bool, cx: &Context<Self>) -> AnyElement {
        let tokens = design();
        let can_work = self.ready && !self.busy;
        div()
            .when_else(hosted, |d| d.size_full(), |d| d.flex_1())
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(tokens.space.lg))
            .child(div().text_size(px(29.)).child("Powermove"))
            .child(
                div()
                    .flex()
                    .gap(px(tokens.space.md))
                    .child(button(
                        "home-new",
                        "New Project",
                        can_work,
                        cx,
                        |editor, _, window, cx| editor.show_new_project(window, cx),
                    ))
                    .child(button(
                        "home-open",
                        "Open Project…",
                        can_work,
                        cx,
                        |editor, _, _, cx| editor.pick(Pick::Project, cx),
                    )),
            )
            .into_any_element()
    }

    fn workspace(&mut self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(self.viewer_view(cx))
                    .child(self.inspector_view(false, cx)),
            )
            .child(self.timeline_view(false, cx))
            .into_any_element()
    }

    pub(super) fn viewer_view(&mut self, cx: &mut Context<Self>) -> Div {
        let tokens = design();
        let preview = self
            .picture
            .as_ref()
            .map(|picture| {
                let texture = picture.clone();
                let size = size(
                    DevicePixels(texture.width() as i32),
                    DevicePixels(texture.height() as i32),
                );
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _| {
                        let bounds = ObjectFit::Contain.get_bounds(bounds, size);
                        window.paint_quad(PaintQuad::new(bounds).background(black()));
                        window.paint_surface(bounds, SurfaceSource::Texture { texture, size });
                    },
                )
                .size_full()
                .into_any_element()
            })
            .unwrap_or_else(|| {
                div()
                    .text_color(rgb(tokens.colors.muted))
                    .child(if self.preview_error.is_some() {
                        "Preview unavailable"
                    } else {
                        "Rendering preview…"
                    })
                    .into_any_element()
            });
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(rgb(tokens.colors.viewer))
                    .p(px(tokens.space.md))
                    .child(preview),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(tokens.space.md))
                    .p(px(tokens.space.sm))
                    .border_t_1()
                    .border_color(rgb(tokens.colors.hairline))
                    .child(button(
                        "start",
                        "First frame",
                        !self.busy,
                        cx,
                        |editor, _, _, cx| editor.seek(0., cx),
                    ))
                    .child(button(
                        "play",
                        if self.playing.is_some() {
                            "Pause"
                        } else {
                            "Play"
                        },
                        !self.busy,
                        cx,
                        |editor, _, _, cx| editor.toggle_play(cx),
                    ))
                    .child(
                        div()
                            .w(px(145.))
                            .text_size(px(12.))
                            .text_color(rgb(tokens.colors.secondary))
                            .child(format!(
                                "{:.2} / {:.2} s",
                                self.time, self.timeline.index.duration
                            )),
                    ),
            )
            .when_some(self.extension_preview_notice.clone(), |root, notice| {
                root.child(
                    div()
                        .px(px(tokens.space.md))
                        .py(px(tokens.space.sm))
                        .border_t_1()
                        .border_color(rgb(tokens.colors.hairline))
                        .text_size(px(12.))
                        .text_color(rgb(tokens.colors.warning))
                        .child(notice),
                )
            })
    }

    pub(super) fn inspector_view(&mut self, hosted: bool, cx: &Context<Self>) -> Div {
        let tokens = design();
        let mut panel = div()
            .flex()
            .flex_col()
            .when_else(hosted, |d| d.size_full(), |d| d.w(px(INSPECTOR_WIDTH)))
            .flex_shrink_0()
            .border_l_1()
            .border_color(rgb(tokens.colors.hairline))
            .bg(rgb(tokens.colors.panel))
            .when(!hosted, |d| {
                d.child(
                    div()
                        .px(px(tokens.space.md))
                        .py(px(tokens.space.sm))
                        .text_size(px(13.))
                        .child("Inspector"),
                )
            });
        let Some(inspector) = &mut self.inspector else {
            return panel;
        };
        let Some(id) = inspector.primary().map(str::to_owned) else {
            return panel.child(
                div()
                    .p(px(tokens.space.md))
                    .text_size(px(12.))
                    .text_color(rgb(tokens.colors.muted))
                    .child("Select a layer to edit its properties"),
            );
        };
        let name = self
            .timeline
            .index
            .layer(&id)
            .map(|layer| layer.name.to_string_lossy())
            .unwrap_or_default();
        panel = panel.child(
            div()
                .px(px(tokens.space.md))
                .pb(px(tokens.space.md))
                .truncate()
                .text_size(px(15.))
                .child(name),
        );
        let mut body = div()
            .id("properties")
            .min_h_0()
            .flex_1()
            .overflow_y_scroll()
            .px(px(tokens.space.md))
            .flex()
            .flex_col()
            .gap(px(tokens.space.xs));
        match inspector.property_window(&id, 0..256, self.time) {
            Ok(window) => {
                for row in window.rows {
                    let path = row.id.path.clone();
                    let mut control = div().flex().items_center().gap(px(4.)).child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .child(property_label(&path)),
                    );
                    let value = row.state.value.as_f64();
                    let editable = !row.state.editable_targets.is_empty() && !self.busy;
                    if let Some(value) = value {
                        let step = if path == "opacity" || path.starts_with("scale") {
                            5.
                        } else {
                            1.
                        };
                        let minus = row.id.clone();
                        let plus = row.id.clone();
                        let key = row.id;
                        control = control
                            .child(button(
                                SharedString::from(format!("minus-{path}")),
                                "−",
                                editable,
                                cx,
                                move |editor, _, _, cx| {
                                    editor.property(minus.clone(), Some(value - step), cx)
                                },
                            ))
                            .child(
                                div()
                                    .w(px(47.))
                                    .text_size(px(12.))
                                    .child(format!("{value:.1}")),
                            )
                            .child(button(
                                SharedString::from(format!("plus-{path}")),
                                "+",
                                editable,
                                cx,
                                move |editor, _, _, cx| {
                                    editor.property(plus.clone(), Some(value + step), cx)
                                },
                            ))
                            .child(button(
                                SharedString::from(format!("key-{path}")),
                                if row.state.key_at_playhead {
                                    "◆"
                                } else {
                                    "◇"
                                },
                                editable,
                                cx,
                                move |editor, _, _, cx| {
                                    editor.property(
                                        PropertyId::new(&key.layer, &key.path),
                                        None,
                                        cx,
                                    )
                                },
                            ));
                    } else {
                        control = control.child(
                            div()
                                .w(px(100.))
                                .truncate()
                                .text_size(px(12.))
                                .text_color(rgb(tokens.colors.secondary))
                                .child(pm_model::json::to_canonical_string(&row.state.value)),
                        );
                    }
                    body = body.child(control);
                }
            }
            Err(error) => body = body.child(div().text_size(px(12.)).child(error.to_string())),
        }
        panel.child(body)
    }

    pub(super) fn timeline_view(&self, hosted: bool, cx: &Context<Self>) -> Div {
        let tokens = design();
        let has_selection = !self.timeline.selection.layers().is_empty() && !self.busy;
        let controls = div()
            .flex()
            .items_center()
            .gap(px(tokens.space.sm))
            .p(px(tokens.space.sm))
            .border_b_1()
            .border_color(rgb(tokens.colors.hairline))
            .child(
                div()
                    .flex_1()
                    .when(!hosted, |d| d.text_size(px(13.)).child("Timeline")),
            )
            .child(button(
                "add-solid",
                "Add Solid",
                !self.busy,
                cx,
                |editor, _, _, cx| editor.add("solid", cx),
            ))
            .child(button(
                "add-text",
                "Add Text",
                !self.busy,
                cx,
                |editor, _, _, cx| editor.add("text", cx),
            ))
            .child(button(
                "split",
                "Split",
                has_selection,
                cx,
                |editor, _, _, cx| {
                    editor.layer_command("split", &[], cx);
                },
            ))
            .child(button(
                "undo",
                "Undo",
                self.published.as_ref().is_some_and(|p| p.history.can_undo) && !self.busy,
                cx,
                |editor, _, _, cx| editor.history(false, cx),
            ))
            .child(button(
                "redo",
                "Redo",
                self.published.as_ref().is_some_and(|p| p.history.can_redo) && !self.busy,
                cx,
                |editor, _, _, cx| editor.history(true, cx),
            ));
        let duration = self.timeline.index.duration.max(0.001);
        let cursor = (self.time / duration).clamp(0., 1.) as f32;
        let entity = cx.weak_entity();
        let ruler = div()
            .flex()
            .h(px(27.))
            .border_b_1()
            .border_color(rgb(tokens.colors.hairline))
            .child(
                div()
                    .w(px(TRACK_LABEL_WIDTH))
                    .flex_shrink_0()
                    .px(px(tokens.space.md))
                    .text_size(px(11.))
                    .text_color(rgb(tokens.colors.muted))
                    .child("Layers"),
            )
            .child(
                div()
                    .id("time-ruler")
                    .flex_1()
                    .relative()
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|editor, event: &MouseDownEvent, _, cx| {
                            let bounds = editor.timeline_bounds;
                            if bounds.size.width > px(0.) {
                                let at = (event.position.x - bounds.origin.x) / bounds.size.width;
                                editor.seek(
                                    f64::from(at.clamp(0., 1.)) * editor.timeline.index.duration,
                                    cx,
                                );
                            }
                        }),
                    )
                    .child(
                        canvas(
                            move |bounds, _, cx| {
                                let _ =
                                    entity.update(cx, |editor, _| editor.timeline_bounds = bounds);
                            },
                            move |bounds, _, window, _| {
                                for i in 0..=10 {
                                    let x = bounds.origin.x
                                        + (bounds.size.width - px(1.)) * (i as f32 / 10.);
                                    let tick = Bounds::new(
                                        point(x, bounds.bottom() - px(7.)),
                                        size(px(1.), px(7.)),
                                    );
                                    let mut mark = PaintQuad::new(tick);
                                    mark.background = rgb(tokens.colors.separator).into();
                                    window.paint_quad(mark);
                                }
                            },
                        )
                        .absolute()
                        .size_full(),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .px(px(3.))
                            .pt(px(1.))
                            .text_size(px(10.))
                            .text_color(rgb(tokens.colors.muted))
                            .children((0..=5).map(|i| {
                                div().child(format!("{:.1}", duration * f64::from(i) / 5.))
                            })),
                    )
                    .child(playhead(cursor)),
            );
        let rows = div()
            .id("track-rows")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .children(self.timeline.index.layers.iter().map(|layer| {
                let id = layer.id.clone();
                let selected = self.timeline.selection.contains(&id);
                let from = (layer.from / duration).clamp(0., 1.) as f32;
                let end = ((layer.from + layer.duration) / duration).clamp(0., 1.) as f32;
                let fill = if selected {
                    tokens.colors.timeline_selected
                } else {
                    tokens.colors.panel_secondary
                };
                let label = layer.name.to_string_lossy();
                div()
                    .id(SharedString::from(format!("layer-{id}")))
                    .flex()
                    .h(px(27.))
                    .items_center()
                    .bg(rgb(if selected {
                        tokens.colors.selected_fill
                    } else {
                        tokens.colors.panel
                    }))
                    .border_b_1()
                    .border_color(rgb(tokens.colors.hairline))
                    .cursor_pointer()
                    .role(Role::ListItem)
                    .aria_label(label.clone())
                    .focusable()
                    .tab_stop(true)
                    .hover_style(|style| style.bg(rgb(tokens.colors.hover)))
                    .on_click(cx.listener(move |editor, event: &ClickEvent, _, cx| {
                        editor.select(id.clone(), event.modifiers().shift, cx)
                    }))
                    .child(
                        div()
                            .w(px(TRACK_LABEL_WIDTH))
                            .flex_shrink_0()
                            .flex()
                            .justify_between()
                            .px(px(tokens.space.md))
                            .gap(px(tokens.space.sm))
                            .text_size(px(12.))
                            .child(div().truncate().child(label.clone()))
                            .child(
                                div()
                                    .text_size(px(10.))
                                    .text_color(rgb(tokens.colors.secondary))
                                    .child(layer.kind.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .h_full()
                            .relative()
                            .child(
                                div()
                                    .absolute()
                                    .left(relative(from))
                                    .w(relative((end - from).max(0.)))
                                    .top(px(3.))
                                    .h(px(20.))
                                    .overflow_hidden()
                                    .truncate()
                                    .rounded(px(tokens.radius.sm))
                                    .px(px(tokens.space.sm))
                                    .bg(rgb(fill))
                                    .text_size(px(11.))
                                    .child(label),
                            )
                            .children(
                                layer
                                    .channels
                                    .iter()
                                    .flat_map(|channel| channel.keys.iter())
                                    .map(|key| {
                                        let at = ((layer.from + key.time) / duration).clamp(0., 1.)
                                            as f32;
                                        div()
                                            .absolute()
                                            .left(relative(at))
                                            .top(px(9.))
                                            .size(px(6.))
                                            .rounded_full()
                                            .bg(rgb(tokens.colors.accent_text))
                                    }),
                            )
                            .child(playhead(cursor)),
                    )
            }));
        div()
            .flex()
            .flex_col()
            .when_else(hosted, |d| d.size_full(), |d| d.h(px(223.)))
            .flex_shrink_0()
            .border_t_1()
            .border_color(rgb(tokens.colors.hairline))
            .bg(rgb(tokens.colors.panel))
            .child(controls)
            .child(ruler)
            .child(rows)
    }
}

fn playhead(fraction: f32) -> Div {
    div()
        .absolute()
        .left(relative(fraction))
        .top_0()
        .h_full()
        .w(px(1.))
        .bg(rgb(design().colors.accent_text))
}
