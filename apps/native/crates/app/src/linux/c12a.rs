//! C12a editing sheets on Linux. The drafts and edit preparation stay in the
//! shared `dialogs` surface/kernel modules; this file owns only Linux sheet
//! event reduction and routing.

use crate::dialogs;
use crate::seams::modal::ModalHost;
use crate::seams::sheet::{SheetEvent, SheetHost, SheetId, surface_blueprint};
use crate::surfaces::dialog_model::{WindowId, number_text};
use gpui::{Context, Window};

pub(super) struct CompositionSheet {
    pub(super) context: dialogs::kernel::Context,
    pub(super) seed: dialogs::CompositionDraft,
    pub(super) settings: bool,
    pub(super) sheet: SheetId,
}

impl super::Editor {
    pub(super) fn show_composition_sheet(
        &mut self,
        settings: bool,
        target: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let owner_key = window.window_handle().window_id().as_u64();
        self.show_composition_sheet_for(settings, target, owner_key, cx);
    }

    pub(super) fn show_composition_sheet_for(
        &mut self,
        settings: bool,
        target: Option<String>,
        owner_key: u64,
        cx: &mut Context<Self>,
    ) {
        if self.composition_sheet.is_some() || self.busy {
            return;
        }
        let owner = crate::platform::WindowRef::new(owner_key);
        if self.sheet_host.modal().active(&owner).is_some() {
            return;
        }
        let Some(project) = self
            .session
            .as_ref()
            .map(|session| session.project.clone())
            .or_else(|| self.published.as_ref().map(|p| p.project.clone()))
        else {
            self.message("Open a project first.", cx);
            return;
        };
        let mut context = match dialogs::kernel::Context::capture(&self.kernel, &project) {
            Ok(context) => context,
            Err(error) => return self.report_dialog_error(error, cx),
        };
        if let Some(target) = target {
            context.composition = target;
        }
        let seed = match context.composition_draft(settings) {
            Ok(draft) => draft,
            Err(error) => return self.report_dialog_error(error, cx),
        };
        let surface = seed.surface(
            crate::surfaces::dialog_model::DialogId(format!("composition:{project}")),
            WindowId(project.clone()),
            settings,
            0,
        );
        let first = surface.first_selected.clone();
        let open = match self.sheet_host.open_blueprint(
            &owner,
            surface_blueprint(&surface),
            first.as_deref(),
        ) {
            Ok(open) => open,
            Err(error) => {
                self.message(format!("The composition sheet could not open: {error}"), cx);
                return;
            }
        };
        let sheet = open.id;
        let events = open.events.clone();
        self.composition_sheet = Some(CompositionSheet {
            context,
            seed,
            settings,
            sheet,
        });
        self.sheet_host.notify(cx);
        cx.spawn(async move |this, cx| {
            while let Ok(event) = events.recv().await {
                let done = this.update(cx, |editor, cx| editor.composition_action(&event, cx));
                if !matches!(done, Ok(false)) {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn close_composition_sheet(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = self.composition_sheet.take() {
            self.sheet_host.close(open.sheet);
            self.sheet_host.notify(cx);
        }
    }

    fn read_composition(
        &self,
        sheet: SheetId,
        seed: &dialogs::CompositionDraft,
    ) -> dialogs::CompositionDraft {
        seed.read(
            |id| self.sheet_host.text(sheet, id),
            self.sheet_host.changed_colour(sheet, "background"),
        )
    }

    /// Mirror the macOS reducer: resolution fills size, validation enables the
    /// footer, duration explains frame count or cut layers. Cancel writes nothing.
    pub(super) fn composition_action(
        &mut self,
        event: &SheetEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(open) = self.composition_sheet.as_ref() else {
            return true;
        };
        let sheet = open.sheet;
        if matches!(event, SheetEvent::Cancelled)
            || matches!(event, SheetEvent::Action(id) if id == "cancel")
        {
            self.close_composition_sheet(cx);
            cx.notify();
            return true;
        }
        if matches!(event, SheetEvent::Action(id) if id == "apply") {
            let draft = self.read_composition(sheet, &open.seed);
            if !draft.errors().is_empty() {
                return false;
            }
            let settings = open.settings;
            let context = open.context.clone();
            let kernel = self.kernel.clone();
            let new_id = (!settings).then(|| pm_kernel::new_id("C"));
            let edit = match context.composition_edit(&draft, new_id.as_deref()) {
                Ok(edit) => edit,
                Err(error) => {
                    self.close_composition_sheet(cx);
                    self.report_dialog_error(error, cx);
                    return true;
                }
            };
            let document = edit.document();
            let pending = edit.submit(&kernel, 0);
            self.close_composition_sheet(cx);
            cx.spawn(async move |this, cx| {
                let result = pending.await;
                let _ = this.update(cx, |editor, cx| match result {
                    Some(Ok(_)) => {
                        if let Some(comp_id) = new_id {
                            editor.open_composition(comp_id, cx);
                        } else {
                            editor.refresh(cx);
                        }
                    }
                    Some(Err(error)) => editor.report_dialog_error(
                        dialogs::kernel::DialogError::Kernel(error.to_string()),
                        cx,
                    ),
                    None => editor.report_dialog_error(dialogs::kernel::DialogError::Stale, cx),
                });
            })
            .detach();
            let _ = document;
            return true;
        }

        if matches!(event, SheetEvent::Action(id) if id == "resolution") {
            let mut draft = self.read_composition(sheet, &open.seed);
            let selected = self.sheet_host.popup(sheet, "resolution");
            if let Some((label, ..)) =
                selected.and_then(|index| pm_builtins::RESOLUTIONS.get(index))
                && draft.choose_resolution(label)
            {
                self.sheet_host
                    .set_text(sheet, "size.0", &number_text(draft.width));
                self.sheet_host
                    .set_text(sheet, "size.1", &number_text(draft.height));
            }
        }
        let current = self.read_composition(sheet, &open.seed);
        self.sheet_host
            .select(sheet, "resolution", current.resolution_index());
        let errors = current.errors();
        let danger = pm_shell::scale().colors.danger;
        for (key, id) in [
            ("name", "name"),
            ("size", "size.0"),
            ("fps", "fps"),
            ("duration", "duration"),
        ] {
            self.sheet_host
                .describe(sheet, id, errors.get(key).copied().unwrap_or(""), danger);
        }
        self.sheet_host.enable(sheet, "apply", errors.is_empty());
        let cut = if open.settings {
            open.context.layers_cut_by(current.duration).unwrap_or(0)
        } else {
            0
        };
        if let Some(error) = errors.get("duration") {
            self.sheet_host.describe(sheet, "duration", error, danger);
        } else {
            let (detail, warns) = current.duration_detail(cut);
            let color = if warns {
                pm_shell::scale().colors.warning
            } else {
                pm_shell::scale().colors.muted
            };
            self.sheet_host.describe(sheet, "duration", &detail, color);
        }
        self.sheet_host.notify(cx);
        false
    }

    pub(super) fn report_dialog_error(
        &mut self,
        error: dialogs::kernel::DialogError,
        cx: &mut Context<Self>,
    ) {
        let text: String = match error {
            dialogs::kernel::DialogError::Invalid(text) => text.into(),
            dialogs::kernel::DialogError::Stale => {
                "The project was changed, so the dialog closed.".into()
            }
            dialogs::kernel::DialogError::MissingBacking(_)
            | dialogs::kernel::DialogError::Kernel(_) => {
                "That change couldn’t be made. The project wasn’t changed.".into()
            }
        };
        self.message(text, cx);
    }
}

pub(super) struct PrecomposeSheet {
    pub(super) seed: dialogs::PrecomposeDraft,
    pub(super) sheet: SheetId,
}

impl super::Editor {
    pub(super) fn show_precompose_sheet(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let owner_key = window.window_handle().window_id().as_u64();
        if self.precompose_sheet.is_some() || self.busy {
            return;
        }
        let owner = crate::platform::WindowRef::new(owner_key);
        if self.sheet_host.modal().active(&owner).is_some() {
            return;
        }
        let Some(published) = self.published.as_ref() else {
            return;
        };
        let Some(seed) = crate::layer_commands::precompose_draft(published) else {
            return;
        };
        let surface = seed.surface(
            crate::surfaces::dialog_model::DialogId("precompose".into()),
            WindowId(published.project.clone()),
        );
        let first = surface.first_selected.clone();
        let open = match self.sheet_host.open_blueprint(
            &owner,
            surface_blueprint(&surface),
            first.as_deref(),
        ) {
            Ok(open) => open,
            Err(error) => {
                self.message(format!("The Pre-compose sheet could not open: {error}"), cx);
                return;
            }
        };
        let sheet = open.id;
        let events = open.events.clone();
        self.precompose_sheet = Some(PrecomposeSheet { seed, sheet });
        self.sheet_host.notify(cx);
        cx.spawn(async move |this, cx| {
            while let Ok(event) = events.recv().await {
                let done = this.update(cx, |editor, cx| editor.precompose_action(&event, cx));
                if !matches!(done, Ok(false)) {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn close_precompose_sheet(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = self.precompose_sheet.take() {
            self.sheet_host.close(open.sheet);
            self.sheet_host.notify(cx);
        }
    }

    fn read_precompose(
        &self,
        sheet: SheetId,
        seed: &dialogs::PrecomposeDraft,
    ) -> dialogs::PrecomposeDraft {
        dialogs::PrecomposeDraft {
            name: self.sheet_host.text(sheet, "name"),
            leave: self.sheet_host.choice(sheet, "leave"),
            adjust_duration: self.sheet_host.choice(sheet, "adjust"),
            size_to_selection: self.sheet_host.choice(sheet, "size"),
            open_after: self.sheet_host.choice(sheet, "open"),
            ..seed.clone()
        }
    }

    pub(super) fn precompose_action(&mut self, event: &SheetEvent, cx: &mut Context<Self>) -> bool {
        let Some(open) = self.precompose_sheet.as_ref() else {
            return true;
        };
        let sheet = open.sheet;
        if matches!(event, SheetEvent::Cancelled)
            || matches!(event, SheetEvent::Action(id) if id == "cancel")
        {
            self.close_precompose_sheet(cx);
            cx.notify();
            return true;
        }
        if matches!(event, SheetEvent::Action(id) if id == "apply") {
            let draft = self.read_precompose(sheet, &open.seed);
            self.close_precompose_sheet(cx);
            if let Some(published) = self.published.clone() {
                let plan = crate::layer_commands::precompose_plan(&published, &draft, self.time);
                if let Some(request) = super::layer_plan_request(&plan, &published) {
                    self.submit(request, None, cx);
                }
            }
            return true;
        }
        if matches!(event, SheetEvent::Action(id) if id == "leave" || id == "move") {
            let leave = self.sheet_host.choice(sheet, "leave");
            let move_all = self.sheet_host.choice(sheet, "move");
            if matches!(event, SheetEvent::Action(id) if id == "leave") && leave {
                self.sheet_host.set_choice(sheet, "move", false);
            }
            if matches!(event, SheetEvent::Action(id) if id == "move") && move_all {
                self.sheet_host.set_choice(sheet, "leave", false);
            }
            let leave = self.sheet_host.choice(sheet, "leave") && open.seed.can_leave;
            self.sheet_host.enable(sheet, "adjust", !leave);
            self.sheet_host.enable(sheet, "size", !leave);
        }
        self.sheet_host.notify(cx);
        false
    }
}

pub(super) struct KeyframeSheet {
    pub(super) kind: dialogs::keyframe_sheet_model::Kind,
    pub(super) ids: Vec<String>,
    pub(super) context: dialogs::kernel::Context,
    pub(super) seeded: dialogs::keyframe_sheet_model::Fields,
    pub(super) sheet: SheetId,
}

impl super::Editor {
    pub(super) fn show_keyframe_sheet(
        &mut self,
        kind: dialogs::keyframe_sheet_model::Kind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let owner_key = window.window_handle().window_id().as_u64();
        let ids = self
            .published
            .as_ref()
            .map(|published| published.selection.keys().to_vec())
            .unwrap_or_default();
        self.show_keyframe_sheet_for(kind, ids, owner_key, cx);
    }

    pub(super) fn show_keyframe_sheet_for(
        &mut self,
        kind: dialogs::keyframe_sheet_model::Kind,
        ids: Vec<String>,
        owner_key: u64,
        cx: &mut Context<Self>,
    ) {
        if self.keyframe_sheet.is_some() || self.busy {
            return;
        }
        let Some(published) = self.published.clone() else {
            return;
        };
        if ids.is_empty() {
            self.message("Select keyframes first.", cx);
            return;
        }
        let owner = crate::platform::WindowRef::new(owner_key);
        if self.sheet_host.modal().active(&owner).is_some() {
            return;
        }
        let Ok(context) = dialogs::kernel::Context::capture(&self.kernel, &published.project)
        else {
            return;
        };
        let keys = match context.keys(&ids) {
            Ok(keys) if !keys.is_empty() => keys,
            _ => return,
        };
        use dialogs::keyframe_sheet_model::{Kind, property_label};
        let id =
            crate::surfaces::dialog_model::DialogId(format!("keyframes:{}", published.project));
        let owner_id = WindowId(published.project.clone());
        let surface = match kind {
            Kind::Value => {
                let values: Vec<f64> = keys.iter().filter_map(|key| key.value.as_f64()).collect();
                dialogs::keyframe_value(
                    id,
                    owner_id,
                    &property_label(&keys[0].track),
                    &format!("{:.2} s", keys[0].time),
                    keys.len(),
                    &[dialogs::MixedNumber::new(&values)],
                    "",
                )
            }
            Kind::Velocity => {
                let number = |values: Vec<f64>| dialogs::MixedNumber::new(&values);
                dialogs::VelocityDraft {
                    incoming_speed: number(keys.iter().map(|key| key.incoming.speed).collect()),
                    incoming_influence: number(
                        keys.iter().map(|key| key.incoming.influence).collect(),
                    ),
                    outgoing_speed: number(keys.iter().map(|key| key.outgoing.speed).collect()),
                    outgoing_influence: number(
                        keys.iter().map(|key| key.outgoing.influence).collect(),
                    ),
                }
                .surface(id, owner_id, keys.len(), "")
            }
            Kind::Scale => dialogs::ScaleDraft::default().surface(id, owner_id),
        };
        let first = surface.first_selected.clone();
        let open = match self.sheet_host.open_blueprint(
            &owner,
            surface_blueprint(&surface),
            first.as_deref(),
        ) {
            Ok(open) => open,
            Err(error) => {
                self.message(format!("The keyframe sheet could not open: {error}"), cx);
                return;
            }
        };
        let sheet = open.id;
        let events = open.events.clone();
        let seeded =
            dialogs::keyframe_sheet_model::Fields::read(|id| self.sheet_host.text(sheet, id));
        self.keyframe_sheet = Some(KeyframeSheet {
            kind,
            ids,
            context,
            seeded,
            sheet,
        });
        self.sheet_host.notify(cx);
        cx.spawn(async move |this, cx| {
            while let Ok(event) = events.recv().await {
                let done = this.update(cx, |editor, cx| editor.keyframe_action(&event, cx));
                if !matches!(done, Ok(false)) {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn close_keyframe_sheet(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = self.keyframe_sheet.take() {
            self.sheet_host.close(open.sheet);
            self.sheet_host.notify(cx);
        }
    }

    fn keyframe_fields(&self, sheet: SheetId) -> dialogs::keyframe_sheet_model::Fields {
        dialogs::keyframe_sheet_model::Fields::read(|id| self.sheet_host.text(sheet, id))
    }

    fn keyframe_valid(
        kind: dialogs::keyframe_sheet_model::Kind,
        fields: &dialogs::keyframe_sheet_model::Fields,
    ) -> bool {
        use dialogs::keyframe_sheet_model::Kind;
        match kind {
            Kind::Value => dialogs::MixedNumber::parsed_input(&fields.value)
                .parsed()
                .is_ok(),
            Kind::Velocity => fields.velocity().valid(),
            Kind::Scale => {
                fields
                    .time
                    .trim()
                    .parse::<f64>()
                    .is_ok_and(|n| n.is_finite() && n > 0.)
                    && fields
                        .value
                        .trim()
                        .parse::<f64>()
                        .is_ok_and(|n| n.is_finite())
            }
        }
    }

    pub(super) fn keyframe_action(&mut self, event: &SheetEvent, cx: &mut Context<Self>) -> bool {
        use dialogs::keyframe_sheet_model::Kind;
        let Some(open) = self.keyframe_sheet.as_ref() else {
            return true;
        };
        let sheet = open.sheet;
        if matches!(event, SheetEvent::Cancelled)
            || matches!(event, SheetEvent::Action(id) if id == "cancel")
        {
            self.close_keyframe_sheet(cx);
            cx.notify();
            return true;
        }
        let fields = self.keyframe_fields(sheet);
        let valid = Self::keyframe_valid(open.kind, &fields);
        let danger = pm_shell::scale().colors.danger;
        match open.kind {
            Kind::Value => self.sheet_host.describe(
                sheet,
                "value",
                if valid { "" } else { dialogs::NUMBER_ERROR },
                danger,
            ),
            Kind::Velocity => self.sheet_host.describe(
                sheet,
                "in.speed",
                if valid { "" } else { dialogs::VELOCITY_ERROR },
                danger,
            ),
            Kind::Scale => {
                let time_valid = fields
                    .time
                    .trim()
                    .parse::<f64>()
                    .is_ok_and(|n| n.is_finite() && n > 0.);
                self.sheet_host.describe(
                    sheet,
                    "time",
                    if time_valid {
                        ""
                    } else {
                        dialogs::TIME_PERCENT_ERROR
                    },
                    danger,
                );
                self.sheet_host.describe(
                    sheet,
                    "value",
                    if fields
                        .value
                        .trim()
                        .parse::<f64>()
                        .is_ok_and(|n| n.is_finite())
                    {
                        ""
                    } else {
                        dialogs::NUMBER_ERROR
                    },
                    danger,
                );
            }
        }
        self.sheet_host.enable(sheet, "apply", valid);
        self.sheet_host.notify(cx);
        if matches!(event, SheetEvent::Action(id) if id == "apply") {
            if !valid {
                return false;
            }
            if fields == open.seeded {
                self.close_keyframe_sheet(cx);
                return true;
            }
            let edit = match dialogs::keyframe_sheet_model::prepare(
                &open.context,
                open.kind,
                &open.ids,
                &fields,
            ) {
                Ok(edit) => edit,
                Err(error) => {
                    self.close_keyframe_sheet(cx);
                    self.report_dialog_error(error, cx);
                    return true;
                }
            };
            let pending = edit.submit(&self.kernel, 0);
            self.close_keyframe_sheet(cx);
            cx.spawn(async move |this, cx| {
                let result = pending.await;
                let _ = this.update(cx, |editor, cx| match result {
                    Some(Ok(_)) => editor.refresh(cx),
                    Some(Err(error)) => editor.report_dialog_error(
                        dialogs::kernel::DialogError::Kernel(error.to_string()),
                        cx,
                    ),
                    None => editor.report_dialog_error(dialogs::kernel::DialogError::Stale, cx),
                });
            })
            .detach();
            return true;
        }
        false
    }
}

pub(super) struct InterpretSheet {
    pub(super) asset: String,
    pub(super) opened: crate::surfaces::interpret_model::Chosen,
    pub(super) sheet: SheetId,
}

fn layer_asset(published: &pm_kernel::Published, layer: &str) -> Option<String> {
    let root = published.snapshot.root()?;
    let at = pm_kernel::model::find_layer(root, layer)?;
    let node = pm_kernel::model::layer_at(root, &at)?;
    node.get("d")?
        .get("asset")?
        .to_value()
        .as_str()
        .map(str::to_owned)
}

fn interpret_asset_command(
    published: &pm_kernel::Published,
    asset_id: &str,
    edit: impl FnOnce(&mut pm_model::Map),
) -> Result<pm_kernel::Command, String> {
    let root = published.snapshot.root().ok_or("Project closed")?;
    let saved = root
        .get("assets")
        .and_then(|assets| assets.get(asset_id))
        .and_then(|asset| asset.get("interpret"))
        .map(pm_model::Node::to_value);
    let mut interpret = saved
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_else(pm_model::Map::new);
    edit(&mut interpret);
    Ok(pm_kernel::MediaCommand::SetInterpretation {
        asset_id: asset_id.into(),
        interpret: (!interpret.is_empty()).then_some(pm_model::Value::Object(interpret)),
    }
    .into())
}

impl super::Editor {
    pub(super) fn show_interpret_footage_sheet(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let owner_key = window.window_handle().window_id().as_u64();
        let asset = self.published.as_ref().and_then(|published| {
            published
                .selection
                .layers()
                .first()
                .and_then(|layer| layer_asset(published, layer))
        });
        let Some(asset) = asset else {
            self.message("Select a video or image clip to interpret", cx);
            return;
        };
        self.show_interpret_asset_sheet(asset, owner_key, cx);
    }

    pub(super) fn show_interpret_asset_sheet(
        &mut self,
        asset: String,
        owner_key: u64,
        cx: &mut Context<Self>,
    ) {
        if self.interpret_sheet.is_some() || self.interpret_opening || self.busy {
            return;
        }
        let Some(published) = self.published.clone() else {
            return;
        };
        let record = published.snapshot.root().and_then(|root| {
            let record = root.get("assets")?.get(&asset)?;
            let kind = record.get("kind")?.to_value().as_str()?.to_owned();
            matches!(kind.as_str(), "video" | "image").then(|| {
                let name = record
                    .get("name")
                    .and_then(|n| n.to_value().as_str().map(str::to_owned))
                    .unwrap_or_else(|| asset.clone());
                let chosen = pm_render::footage::interpretation(record).unwrap_or_default();
                let sequence = pm_render::footage::is_sequence(record);
                (kind == "video", name, chosen, sequence)
            })
        });
        let Some((video, name, chosen, sequence)) = record else {
            self.message("Only video and images can be interpreted", cx);
            return;
        };
        let entry = published.media.get(&asset).cloned();
        self.interpret_opening = true;
        let project = published.project.clone();
        cx.spawn(async move |this, cx| {
            let (reading, gain_map) = cx
                .background_executor()
                .spawn({
                    let chosen = chosen.clone();
                    async move {
                        let media = entry.and_then(|entry| {
                            if let pm_kernel::project_io::MediaSource::File { path, .. } =
                                &entry.source
                            {
                                return Some((path.clone(), None));
                            }
                            let temporary = tempfile::Builder::new()
                                .prefix("powermove-interpret-")
                                .tempdir()
                                .ok()?;
                            let path = temporary.path().join("media");
                            entry.copy_to(&path).ok()?;
                            Some((path, Some(temporary)))
                        });
                        let path = media.as_ref().map(|(path, _)| path.clone());
                        let reading = path.clone().filter(|_| video).and_then(|path| {
                            crate::surfaces::interpret_model::video_reading(
                                &path, &chosen, sequence,
                            )
                        });
                        let gain_map = path.filter(|_| !video && !sequence).is_some_and(|path| {
                            pm_media::image::has_gain_map(&path).unwrap_or(false)
                        });
                        drop(media);
                        (reading, gain_map)
                    }
                })
                .await;
            let _ = this.update(cx, |editor, cx| {
                editor.interpret_opening = false;
                editor.open_interpret_sheet(
                    owner_key, project, asset, name, video, chosen, reading, gain_map, cx,
                );
            });
        })
        .detach();
    }

    #[allow(clippy::too_many_arguments)]
    fn open_interpret_sheet(
        &mut self,
        owner_key: u64,
        project: String,
        asset: String,
        name: String,
        video: bool,
        chosen: pm_media::interpret::Interpretation,
        reading: Option<pm_media::interpret::VideoReading>,
        gain_map: bool,
        cx: &mut Context<Self>,
    ) {
        if self.interpret_sheet.is_some() {
            return;
        }
        let owner = crate::platform::WindowRef::new(owner_key);
        if self.sheet_host.modal().active(&owner).is_some() {
            return;
        }
        let surface = crate::surfaces::interpret_model::surface(
            crate::surfaces::dialog_model::DialogId(format!("interpret:{project}")),
            WindowId(project),
            &name,
            video,
            &chosen,
            reading.as_ref(),
            gain_map,
        );
        let opened = crate::surfaces::interpret_model::Chosen::shown(&surface);
        let open = match self
            .sheet_host
            .open_blueprint(&owner, surface_blueprint(&surface), None)
        {
            Ok(open) => open,
            Err(error) => {
                self.message(
                    format!("The Interpret Footage sheet could not open: {error}"),
                    cx,
                );
                return;
            }
        };
        let sheet = open.id;
        let events = open.events.clone();
        self.interpret_sheet = Some(InterpretSheet {
            asset,
            opened,
            sheet,
        });
        self.sheet_host.notify(cx);
        cx.spawn(async move |this, cx| {
            while let Ok(event) = events.recv().await {
                let done = this.update(cx, |editor, cx| editor.interpret_action(&event, cx));
                if !matches!(done, Ok(false)) {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn close_interpret_sheet(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = self.interpret_sheet.take() {
            self.sheet_host.close(open.sheet);
            self.sheet_host.notify(cx);
        }
    }

    pub(super) fn interpret_action(&mut self, event: &SheetEvent, cx: &mut Context<Self>) -> bool {
        let Some(open) = self.interpret_sheet.as_ref() else {
            return true;
        };
        let sheet = open.sheet;
        if matches!(event, SheetEvent::Cancelled)
            || matches!(event, SheetEvent::Action(id) if id == "cancel")
        {
            self.close_interpret_sheet(cx);
            cx.notify();
            return true;
        }
        if matches!(event, SheetEvent::Action(id) if id == "apply") {
            let chosen = crate::surfaces::interpret_model::Chosen::read(
                |id| self.sheet_host.popup(sheet, id),
                self.sheet_host.changed_colour(sheet, "alphaMatte"),
            );
            let opened = open.opened.clone();
            let asset = open.asset.clone();
            self.close_interpret_sheet(cx);
            if chosen.write(&opened, &mut pm_model::Map::new())
                && let Some(published) = self.published.clone()
            {
                match interpret_asset_command(&published, &asset, |interpret| {
                    chosen.write(&opened, interpret);
                }) {
                    Ok(command) => self.commands("Interpret Footage", vec![command], None, cx),
                    Err(message) => self.message(message, cx),
                }
            }
            return true;
        }
        false
    }
}
