//! S029 Keyframe Value, Keyframe Velocity and Scale Keyframes, on the selected keys.
use crate::{
    dialogs::{
        MixedNumber, ScaleDraft, VelocityDraft,
        kernel::{Context as Dialog, DialogError},
        keyframe_value,
    },
    session::Controller,
    sheets::{OpenSheet, from_surface},
    surfaces::dialog_model::{DialogId, WindowId},
};
use gpui::{prelude::*, *};
use std::rc::Rc;

pub use crate::dialogs::keyframe_sheet_model::{Fields, Kind, prepare, property_label};

impl Controller {
    pub fn keyframe_sheet(&mut self, kind: Kind, cx: &mut Context<Self>) {
        let Some(published) = self.published.clone() else {
            return;
        };
        self.keyframe_sheet_for(kind, published.selection.keys().to_vec(), cx);
    }
    /// The sheet on given keys (a timeline right-click on clicked keys).
    pub fn keyframe_sheet_for(&mut self, kind: Kind, ids: Vec<String>, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else {
            return;
        };
        if ids.is_empty() {
            self.message = "Select keyframes first.".into();
            cx.notify();
            return;
        }
        let Ok(context) = Dialog::capture(&self.kernel, &session.project) else {
            return;
        };
        let keys = match context.keys(&ids) {
            Ok(keys) if !keys.is_empty() => keys,
            _ => return,
        };
        let id = DialogId(format!("keyframes:{}", session.project));
        let owner = WindowId(session.project.clone());
        let surface = match kind {
            Kind::Value => {
                let values: Vec<f64> = keys.iter().filter_map(|k| k.value.as_f64()).collect();
                keyframe_value(
                    id,
                    owner,
                    &property_label(&keys[0].track),
                    &format!("{:.2} s", keys[0].time),
                    keys.len(),
                    &[MixedNumber::new(&values)],
                    "",
                )
            }
            Kind::Velocity => {
                let number = |values: Vec<f64>| MixedNumber::new(&values);
                VelocityDraft {
                    incoming_speed: number(keys.iter().map(|k| k.incoming.speed).collect()),
                    incoming_influence: number(keys.iter().map(|k| k.incoming.influence).collect()),
                    outgoing_speed: number(keys.iter().map(|k| k.outgoing.speed).collect()),
                    outgoing_influence: number(keys.iter().map(|k| k.outgoing.influence).collect()),
                }
                .surface(id, owner, keys.len(), "")
            }
            Kind::Scale => ScaleDraft::default().surface(id, owner),
        };
        let tokens = self.host.borrow().tokens.clone();
        let open = OpenSheet::present(
            from_surface(&surface, &tokens),
            &self.host.borrow().window,
            surface.first_selected.as_deref(),
        );
        let (actions, kernel) = (open.actions.clone(), self.kernel.clone());
        let open = Rc::new(open);
        // Apply with nothing typed is no edit: velocity would turn keys Bezier.
        let seeded = Fields::read(|id| open.text(id));
        cx.spawn(async move |this, cx| {
            while let Ok(action) = actions.recv().await {
                match action.as_str() {
                    "cancel" => {
                        open.close();
                        return;
                    }
                    "apply" => {
                        let fields = Fields::read(|id| open.text(id));
                        if fields == seeded {
                            open.close();
                            return;
                        }
                        let (context, kernel, ids) = (context.clone(), kernel.clone(), ids.clone());
                        let result = cx
                            .background_executor()
                            .spawn(async move {
                                let edit = prepare(&context, kind, &ids, &fields)?;
                                edit.submit(&kernel, 0)
                                    .wait()
                                    .ok_or(DialogError::Stale)?
                                    .map_err(|e| DialogError::Kernel(e.to_string()))?;
                                Ok::<_, DialogError>(())
                            })
                            .await;
                        open.close();
                        let _ = this.update(cx, |v, cx| match result {
                            Ok(()) => v.refresh(cx),
                            Err(error) => v.report_dialog_error(error, cx),
                        });
                        return;
                    }
                    _ => {}
                }
            }
        })
        .detach();
    }
}
