//! Linux services for the shared native timeline surface.
use super::{Editor, Pick};
use crate::timeline_surface::{Choose, Delegate, Dropped, EffectDrop, MediaDrop, TimelineSurface};
use gpui::{App, AppContext, Context, Entity, WeakEntity, Window, prelude::*};
use pm_panel_timeline::HostEffect;
use pm_shell::menu::MenuEntry;
use serde_json::{Value, json};
use std::rc::Rc;

pub(super) fn mount(editor: &mut Editor, cx: &mut Context<Editor>) {
    let (Some(published), Some(host)) = (&editor.published, &editor.panels.host) else {
        return;
    };
    let tokens = host.borrow().tokens().clone();
    let kernel = editor.kernel.clone();
    let project = published.project.clone();
    let delegate = Rc::new(TimelineHost(cx.entity().downgrade()));
    editor.timeline_surface =
        Some(cx.new(|cx| {
            TimelineSurface::new(kernel, project, tokens, delegate, Default::default(), cx)
        }));
}

/// Tests: the surface without the shell's panel host around it.
#[cfg(test)]
pub(super) fn mount_test(editor: &mut Editor, cx: &mut Context<Editor>) {
    let Some(published) = &editor.published else {
        return;
    };
    let kernel = editor.kernel.clone();
    let project = published.project.clone();
    let delegate = Rc::new(TimelineHost(cx.entity().downgrade()));
    editor.timeline_surface = Some(cx.new(|cx| {
        TimelineSurface::new(
            kernel,
            project,
            pm_shell::scale().clone(),
            delegate,
            Default::default(),
            cx,
        )
    }));
}

struct TimelineHost(WeakEntity<Editor>);

impl TimelineHost {
    fn keyframe_sheet(
        &self,
        kind: crate::dialogs::keyframe_sheet_model::Kind,
        keys: Vec<String>,
        cx: &mut App,
    ) {
        let _ = self.0.update(cx, |editor, cx| {
            let owner = editor.window_ref().key();
            editor.show_keyframe_sheet_for(kind, keys, owner, cx);
        });
    }
}

impl Delegate for TimelineHost {
    fn time(&self, cx: &App) -> f64 {
        self.0.upgrade().map_or(0., |e| e.read(cx).time)
    }

    fn seek(&self, seconds: f64, cx: &mut App) {
        let _ = self.0.update(cx, |editor, cx| editor.seek(seconds, cx));
    }

    fn scrubbing(&self, on: bool, cx: &mut App) {
        let _ = self.0.update(cx, |editor, cx| {
            if editor.scrubbing != on {
                editor.scrubbing = on;
                editor.request_preview(cx);
                editor.publish_panels();
            }
        });
    }

    fn skim(&self, seconds: Option<f64>, cx: &mut App) {
        let _ = self.0.update(cx, |editor, cx| editor.skim(seconds, cx));
    }

    fn skimming(&self, cx: &App) -> bool {
        self.0.upgrade().is_some_and(|e| e.read(cx).skimming.on)
    }

    fn skimmer_shown(&self, cx: &App) -> bool {
        self.0
            .upgrade()
            .is_some_and(|e| e.read(cx).skimming.at.is_some())
    }

    fn timing_preview(&self, snapshot: Option<pm_kernel::Snapshot>, cx: &mut App) {
        let _ = self.0.update(cx, |editor, cx| {
            editor.gesture_snapshot = snapshot;
            editor.request_preview(cx);
        });
    }

    fn effect(&self, effect: HostEffect, cx: &mut App) {
        match effect {
            HostEffect::Seek(time) => self.seek(time, cx),
            HostEffect::Status(message) => self.report(message, cx),
            HostEffect::LockedStrip { message, .. } => {
                self.report(message.unwrap_or_else(|| "Layer is locked".into()), cx);
            }
            HostEffect::Run(name) => self.command(&name, cx),
            HostEffect::TogglePlayback => self.command("play", cx),
            HostEffect::Import { .. } => self.command("import", cx),
            HostEffect::FrameComposition => self.command("viewer.fit", cx),
            HostEffect::OpenComposition(id) => {
                let _ = self
                    .0
                    .update(cx, |editor, cx| editor.open_composition(id, cx));
            }
            HostEffect::CopyKeys(tracks) => {
                let metadata = crate::layer_commands::encode_keys_clipboard(&tracks)
                    .map(|payload| super::keys_clipboard_metadata(&payload))
                    .unwrap_or_else(|_| super::KEYS_CLIPBOARD_METADATA.to_owned());
                super::write_powermove_clipboard(
                    cx,
                    "Powermove keyframes".into(),
                    &metadata,
                    super::LinuxClipboard::Keys(tracks),
                );
            }
            HostEffect::EditKeyValues(keys) => {
                self.keyframe_sheet(crate::dialogs::keyframe_sheet_model::Kind::Value, keys, cx)
            }
            HostEffect::EditVelocity(keys) => self.keyframe_sheet(
                crate::dialogs::keyframe_sheet_model::Kind::Velocity,
                keys,
                cx,
            ),
            HostEffect::ScaleKeys(keys) => {
                self.keyframe_sheet(crate::dialogs::keyframe_sheet_model::Kind::Scale, keys, cx)
            }
            _ => {}
        }
    }

    fn report(&self, message: String, cx: &mut App) {
        let _ = self.0.update(cx, |editor, cx| editor.message(message, cx));
    }

    fn command(&self, name: &str, cx: &mut App) {
        if let Some(editor) = self.0.upgrade()
            && let Some(host) = &editor.read(cx).panels.host
        {
            host.borrow().send_command(name, vec![]);
        }
    }

    fn drop_media(&self, drop: MediaDrop, cx: &mut App) {
        let _ = self.0.update(cx, |editor, cx| match drop.what {
            Dropped::Files { paths, alt } => {
                let (projects, media): (Vec<_>, Vec<_>) = paths.into_iter().partition(|path| {
                    path.extension()
                        .is_some_and(|value| value.eq_ignore_ascii_case("pmv"))
                });
                if let Some(path) = projects.first() {
                    editor.drop_file(path, cx);
                } else {
                    editor.import_files(
                        media,
                        Some((drop.at, drop.index)),
                        None,
                        alt,
                        pm_builtins::media_import::SvgPlacement {
                            mode: if alt {
                                pm_builtins::svg_import::SvgMode::Image
                            } else {
                                pm_builtins::svg_import::SvgMode::Editable
                            },
                            center: None,
                            at: Some(drop.at),
                        },
                        false,
                        cx,
                    );
                }
            }
            Dropped::ProjectItems | Dropped::ProjectItemsAsImage => editor.place_project_drag(
                drop.at,
                drop.index,
                matches!(drop.what, Dropped::ProjectItemsAsImage),
                cx,
            ),
        });
    }

    fn drop_effect(&self, drop: EffectDrop, cx: &mut App) {
        let _ = self
            .0
            .update(cx, |editor, cx| editor.drop_timeline_effect(drop, cx));
    }

    fn layer_menu_rows(&self, layer: &str, _: &App) -> Vec<Value> {
        vec![
            json!({"id":"deleteLayer", "label":"Delete", "args":[layer]}),
            json!({"id":"splitLayer", "label":"Split at Playhead", "args":[layer]}),
        ]
    }

    fn run(&self, name: &str, args: Vec<Value>, cx: &mut App) {
        if let Some(editor) = self.0.upgrade()
            && let Some(host) = &editor.read(cx).panels.host
        {
            host.borrow().send_command(name, args);
        }
    }

    fn menu(&self, items: Vec<Value>, window: &mut Window, cx: &mut App, choose: Choose) {
        let at = window.mouse_position();
        let _ = self.0.update(cx, |editor, cx| {
            let Some(host) = &editor.panels.host else {
                return;
            };
            let mut index = 0;
            let entries = menu_rows(&items, &mut index);
            if entries.is_empty() {
                return;
            }
            editor.timeline_menu = Some(choose);
            host.borrow()
                .context_menu(&entries, f32::from(at.x), f32::from(at.y));
            cx.notify();
        });
    }
}

fn menu_rows(values: &[Value], index: &mut usize) -> Vec<MenuEntry> {
    values
        .iter()
        .filter_map(|row| {
            let current = *index;
            *index += 1;
            if row.is_null() {
                return Some(MenuEntry::separator());
            }
            let label = row["label"].as_str()?;
            if let Some(children) = row["children"].as_array() {
                return Some(MenuEntry::submenu(label, menu_rows(children, index)));
            }
            if row["header"] == true {
                return Some(MenuEntry::header(label));
            }
            let mut item = MenuEntry::item(label, format!("linux.timeline.menu.{current}"))
                .checked(row["checked"] == true);
            item.enabled = row["disabled"] != true;
            Some(item)
        })
        .collect()
}

pub(crate) fn layer_menu_choice(rows: &[Value], index: usize) -> Option<(String, Vec<Value>)> {
    fn find<'a>(rows: &'a [Value], index: usize, next: &mut usize) -> Option<&'a Value> {
        for row in rows {
            let current = *next;
            *next += 1;
            if current == index {
                return Some(row);
            }
            if let Some(found) = row["children"]
                .as_array()
                .and_then(|rows| find(rows, index, next))
            {
                return Some(found);
            }
        }
        None
    }
    let row = find(rows, index, &mut 0)?;
    let command = row["id"].as_str()?.to_owned();
    Some((command, row["args"].as_array().cloned().unwrap_or_default()))
}

impl Editor {
    pub(super) fn timeline_available(&self, name: &str) -> bool {
        self.timeline_surface.is_some()
            && (matches!(
                name,
                "timeline.fit"
                    | "timeline.zoomIn"
                    | "timeline.zoomOut"
                    | "timeline.toggleMode"
                    | "timeline.toggleSnapping"
                    | "timeline.toggleShy"
                    | "timeline.showGraph"
                    | "timeline.focusGraph"
            ) || name.starts_with("timeline.tool:"))
    }

    pub(super) fn timeline_effect(
        &mut self,
        name: &str,
        args: &[Value],
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(index) = name
            .strip_prefix("linux.timeline.menu.")
            .and_then(|s| s.parse().ok())
        {
            if let Some(choose) = self.timeline_menu.take() {
                cx.defer(move |cx| choose(Some(index), cx));
            }
            return true;
        }
        let Some(timeline) = self.timeline_surface.clone() else {
            return false;
        };
        if name == "importAt" {
            self.pick(Pick::Media, cx);
            return true;
        }
        if matches!(name, "deleteLayer" | "splitLayer")
            && let Some(id) = args.first().and_then(Value::as_str)
        {
            let command = if name == "deleteLayer" {
                pm_kernel::LayerCommand::DeleteAt {
                    layer_ids: vec![id.into()],
                    time: self.time,
                }
                .into()
            } else {
                pm_kernel::TimingCommand::Split {
                    layer_ids: vec![id.into()],
                    time: self.time,
                    new_ids: vec![pm_kernel::new_id("L")],
                }
                .into()
            };
            self.commands(
                if name == "deleteLayer" {
                    "Delete layer"
                } else {
                    "Split"
                },
                vec![command],
                None,
                cx,
            );
            return true;
        }
        if !self.timeline_available(name) && name != "frameView" {
            return false;
        }
        if matches!(name, "timeline.showGraph" | "timeline.focusGraph") {
            let [Some(layer), Some(channel)] =
                [0, 1].map(|index| args.get(index).and_then(Value::as_str).map(str::to_owned))
            else {
                return false;
            };
            if name == "timeline.showGraph" {
                let keys = args
                    .get(2)
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect();
                cx.defer(move |cx| {
                    timeline.update(cx, |timeline, cx| {
                        timeline.show_graph(layer, channel, keys, cx)
                    })
                });
            } else {
                cx.defer(move |cx| {
                    timeline.update(cx, |timeline, cx| timeline.focus_graph(layer, channel, cx))
                });
            }
            return true;
        }
        let action = if name == "frameView" {
            "timeline.fit".to_owned()
        } else {
            name.to_owned()
        };
        let time = self.time;
        cx.defer(move |cx| {
            timeline.update(cx, |timeline, cx| {
                timeline.command(&action, time, None, false, cx)
            })
        });
        true
    }
}

pub(super) fn view(timeline: Entity<TimelineSurface>, time: f64) -> impl IntoElement {
    use gpui::{Bounds, PaintQuad, canvas, div, point, px, rgb, size};

    let source = timeline.clone();
    div().size_full().relative().child(timeline).child(
        canvas(
            move |_, _, cx| {
                let timeline = source.read(cx);
                (timeline.time_mapping(), timeline.bar_height())
            },
            move |bounds, ((pps, scroll, column), footer), window, _| {
                let tokens = pm_shell::scale();
                let mark = tokens.playhead();
                let x = (column + (time - scroll) * pps) as f32;
                if x < column as f32 || px(x) >= bounds.size.width {
                    return;
                }
                let height = bounds.size.height - px(footer as f32);
                let at = bounds.origin + point(px(x), px(0.));
                let line = Bounds::new(at, size(px(mark.line), height));
                let pin = Bounds::new(
                    at - point(px(mark.head / 2.), px(0.)),
                    size(px(mark.head), px(6.)),
                );
                window.paint_quad(PaintQuad::new(line).background(rgb(mark.color)));
                window.paint_quad(PaintQuad::new(pin).background(rgb(mark.color)));
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full(),
    )
}
