//! macOS Speed/Duration presenter over the portable sheet seam. The draft,
//! validation and commit plan live in `surfaces::speed_sheet_model` and are
//! shared with Linux.
use crate::seams::sheet::{SheetEvent, SheetHost, SheetId};
use crate::seams::window::ShellWindow;
use crate::session::Controller;
use crate::sheets::AppKitSheetHost;
pub use crate::surfaces::speed_sheet_model::{Draft, Fields, REMAPPED, SPEED_ERROR};
use gpui::{prelude::*, *};
use std::cell::RefCell;
use std::rc::Rc;

fn read_fields(host: &AppKitSheetHost, sheet: SheetId) -> Fields {
    Fields::read(|id| match id {
        "reverse" | "pitch" | "ripple" => host.choice(sheet, id).to_string(),
        _ => host.text(sheet, id),
    })
}

impl Controller {
    /// Speed/Duration… on the selected clip.
    pub fn speed_sheet(&mut self, cx: &mut Context<Self>) {
        let (Some(_session), Some(published)) = (self.session.clone(), self.published.clone())
        else {
            return;
        };
        let tracks = crate::layer_commands::shows_tracks(&published);
        let Some(draft) = Draft::of(&published, tracks) else {
            self.message = "Select a video or audio clip first.".into();
            cx.notify();
            return;
        };
        let tokens = self.host.borrow().tokens.clone();
        let owner_ref = self.host.borrow().window_ref();
        let host = Rc::new(RefCell::new(AppKitSheetHost::new(tokens)));
        let Ok(open) =
            host.borrow_mut()
                .open_blueprint(&owner_ref, draft.blueprint(), Some("speed"))
        else {
            return;
        };
        let sheet = open.id;
        let events = open.events.clone();
        let seeded = read_fields(&host.borrow(), sheet);
        let time = self.time();
        cx.spawn(async move |this, cx| {
            while let Ok(event) = events.recv().await {
                match event {
                    SheetEvent::Cancelled => break,
                    SheetEvent::Action(action) if action == "cancel" => break,
                    SheetEvent::Action(action) if action == "apply" => {
                        let fields = read_fields(&host.borrow(), sheet);
                        let planned = draft.plan(&fields, &seeded, time, |c| {
                            crate::layer_commands::in_tracks(&published, c)
                        });
                        host.borrow_mut().close(sheet);
                        let _ = this.update(cx, |v, cx| match planned {
                            Ok(Some(plan)) => v.run_layer_plan(plan, cx),
                            Ok(None) => {}
                            Err(message) => {
                                v.message = message.into();
                                cx.notify();
                            }
                        });
                        return;
                    }
                    _ => {}
                }
            }
            host.borrow_mut().close(sheet);
        })
        .detach();
    }
}
