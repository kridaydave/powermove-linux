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

