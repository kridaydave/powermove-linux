//! C12b editing sheets on Linux. Speed/Duration and the expression editor use
//! the portable models in `surfaces`; this file owns only Linux sheet event
//! reduction and routing.

use crate::seams::modal::ModalHost;
use crate::seams::sheet::{SheetEvent, SheetHost, SheetId};
use crate::surfaces::expression_sheet_model::{Target, problem_at, status};
use crate::surfaces::speed_sheet_model::{Draft, Fields};
use gpui::{Context, Window};

pub(super) struct SpeedSheet {
    pub(super) draft: Draft,
    pub(super) seeded: Fields,
    pub(super) time: f64,
    pub(super) source: super::PlanSource,
    pub(super) sheet: SheetId,
}

fn speed_fields(host: &super::sheet::LinuxSheetHost, sheet: SheetId) -> Fields {
    Fields::read(|id| match id {
        "reverse" | "pitch" | "ripple" => host.choice(sheet, id).to_string(),
        _ => host.text(sheet, id),
    })
}

impl super::Editor {
    pub(super) fn show_speed_sheet(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let owner_key = window.window_handle().window_id().as_u64();
        self.show_speed_sheet_for(owner_key, cx);
    }

    pub(super) fn show_speed_sheet_for(&mut self, owner_key: u64, cx: &mut Context<Self>) {
        if self.speed_sheet.is_some() || self.busy {
            return;
        }
        let Some(published) = self.published.clone() else {
            return;
        };
        let owner = crate::platform::WindowRef::new(owner_key);
        if self.sheet_host.modal().active(&owner).is_some() {
            return;
        }
        let tracks = crate::layer_commands::shows_tracks(&published);
        let Some(draft) = Draft::of(&published, tracks) else {
            self.message("Select a video or audio clip first.", cx);
            return;
        };
        let open = match self
            .sheet_host
            .open_blueprint(&owner, draft.blueprint(), Some("speed"))
        {
            Ok(open) => open,
            Err(error) => {
                self.message(
                    format!("The Speed/Duration sheet could not open: {error}"),
                    cx,
                );
                return;
            }
        };
        let sheet = open.id;
        let events = open.events.clone();
        let seeded = speed_fields(&self.sheet_host, sheet);
        self.speed_sheet = Some(SpeedSheet {
            draft,
            seeded,
            time: self.time,
            source: super::PlanSource::capture(&published),
            sheet,
        });
        self.sheet_host.notify(cx);
        cx.spawn(async move |this, cx| {
            while let Ok(event) = events.recv().await {
                let done = this.update(cx, |editor, cx| editor.speed_action(&event, cx));
                if !matches!(done, Ok(false)) {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn close_speed_sheet(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = self.speed_sheet.take() {
            self.sheet_host.close(open.sheet);
            self.sheet_host.notify(cx);
        }
    }

    /// Apply commits the same timing plan as macOS. Cancel writes nothing.
    pub(super) fn speed_action(&mut self, event: &SheetEvent, cx: &mut Context<Self>) -> bool {
        let Some(open) = self.speed_sheet.as_ref() else {
            return true;
        };
        let sheet = open.sheet;
        if matches!(event, SheetEvent::Cancelled)
            || matches!(event, SheetEvent::Action(id) if id == "cancel")
        {
            self.close_speed_sheet(cx);
            cx.notify();
            return true;
        }
        if matches!(event, SheetEvent::Action(id) if id == "apply") {
            let fields = speed_fields(&self.sheet_host, sheet);
            let published = open.source.published.clone();
            let planned = open
                .draft
                .plan(&fields, &open.seeded, open.time, |command| {
                    crate::layer_commands::in_tracks(&published, command)
                });
            let source = open.source.clone();
            self.close_speed_sheet(cx);
            match planned {
                Ok(Some(plan)) => {
                    if !self.run_layer_plan(plan, &source, None, cx) {
                        self.message(super::COMMAND_CANCELLED, cx);
                    }
                }
                Ok(None) => {}
                Err(message) => self.message(message, cx),
            }
            return true;
        }
        self.sheet_host.notify(cx);
        false
    }
}

pub(super) struct ExpressionSheet {
    pub(super) target: Target,
    pub(super) sheet: SheetId,
}

impl super::Editor {
    pub(super) fn show_expression_sheet(
        &mut self,
        input: &serde_json::Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let owner_key = window.window_handle().window_id().as_u64();
        self.show_expression_sheet_for(input, owner_key, cx);
    }

    pub(super) fn show_expression_sheet_for(
        &mut self,
        input: &serde_json::Value,
        owner_key: u64,
        cx: &mut Context<Self>,
    ) {
        if self.expression_sheet.is_some() || self.busy {
            return;
        }
        let (Some(target), Some(published)) = (Target::read(input), self.published.clone()) else {
            return;
        };
        if published.snapshot.doc_id != target.document {
            return;
        }
        let owner = crate::platform::WindowRef::new(owner_key);
        if self.sheet_host.modal().active(&owner).is_some() {
            return;
        }
        let open =
            match self
                .sheet_host
                .open_blueprint(&owner, target.blueprint(), Some("expression"))
            {
                Ok(open) => open,
                Err(error) => {
                    self.message(format!("The expression sheet could not open: {error}"), cx);
                    return;
                }
            };
        let sheet = open.id;
        let events = open.events.clone();
        self.expression_sheet = Some(ExpressionSheet { target, sheet });
        self.validate_expression_sheet(sheet);
        self.sheet_host.notify(cx);
        cx.spawn(async move |this, cx| {
            while let Ok(event) = events.recv().await {
                let done = this.update(cx, |editor, cx| editor.expression_action(&event, cx));
                if !matches!(done, Ok(false)) {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn close_expression_sheet(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = self.expression_sheet.take() {
            self.sheet_host.close(open.sheet);
            self.sheet_host.notify(cx);
        }
    }

    fn validate_expression_sheet(&mut self, sheet: SheetId) {
        let typed = self.sheet_host.text(sheet, "expression");
        let (text, bad) = status(&typed);
        let tokens = pm_shell::scale();
        let rgb = if bad {
            tokens.colors.danger
        } else {
            tokens.colors.muted
        };
        self.sheet_host.describe(sheet, "expression", &text, rgb);
        self.sheet_host.mark(
            sheet,
            "expression",
            bad.then(|| problem_at(&typed)).flatten(),
            tokens.colors.danger,
        );
        self.sheet_host.enable(sheet, "apply", !bad);
    }

    /// Live validation and marks mirror macOS; Apply writes one kernel
    /// transaction. Cancel writes nothing.
    pub(super) fn expression_action(&mut self, event: &SheetEvent, cx: &mut Context<Self>) -> bool {
        let Some((target, sheet)) = self
            .expression_sheet
            .as_ref()
            .map(|open| (open.target.clone(), open.sheet))
        else {
            return true;
        };
        if matches!(event, SheetEvent::Cancelled)
            || matches!(event, SheetEvent::Action(id) if id == "cancel")
        {
            self.close_expression_sheet(cx);
            cx.notify();
            return true;
        }
        if matches!(event, SheetEvent::Changed { id, .. } if id == "expression")
            || matches!(event, SheetEvent::Committed { id, .. } if id == "expression")
        {
            self.validate_expression_sheet(sheet);
            self.sheet_host.notify(cx);
        }
        if matches!(event, SheetEvent::Action(id) if id == "apply") {
            let typed = self.sheet_host.text(sheet, "expression");
            let revision = self
                .published
                .as_ref()
                .map(|published| published.revision());
            let call = match target.apply(&typed, revision) {
                Ok(Some(call)) => call,
                Ok(None) => {
                    self.close_expression_sheet(cx);
                    return true;
                }
                Err(problem) => {
                    let danger = pm_shell::scale().colors.danger;
                    self.sheet_host
                        .describe(sheet, "expression", &problem, danger);
                    self.sheet_host.enable(sheet, "apply", false);
                    self.sheet_host.notify(cx);
                    return false;
                }
            };
            self.close_expression_sheet(cx);
            let document = self
                .published
                .as_ref()
                .map(|published| published.snapshot.doc_id);
            let mut request = pm_kernel::Request::new(pm_kernel::Caller::native(), call);
            if let Some(document) = document {
                request = request.with_document(document);
            }
            self.submit(request, None, cx);
            return true;
        }
        false
    }
}
