//! macOS expression-editor presenter over the portable sheet seam. Targeting,
//! validation, parser marks and the kernel write live in
//! `surfaces::expression_sheet_model` and are shared with Linux.
use crate::seams::sheet::{SheetEvent, SheetHost};
use crate::seams::window::ShellWindow;
use crate::session::Controller;
use crate::sheets::AppKitSheetHost;
pub use crate::surfaces::expression_sheet_model::{STARTING, Target, problem_at, status};
use gpui::Context;
use pm_kernel::{Caller, Reply, Request};
use std::cell::RefCell;
use std::rc::Rc;

impl Controller {
    pub fn expression_sheet(&mut self, input: &serde_json::Value, cx: &mut Context<Self>) {
        let (Some(target), Some(session)) = (Target::read(input), self.session.clone()) else {
            return;
        };
        if self
            .published
            .as_ref()
            .is_none_or(|p| p.snapshot.doc_id != target.document)
        {
            return;
        }
        let tokens = self.host.borrow().tokens.clone();
        let (muted, danger) = (tokens.colors.muted, tokens.colors.danger);
        let owner = self.host.borrow().window_ref();
        let host = Rc::new(RefCell::new(AppKitSheetHost::new(tokens)));
        let Ok(open) =
            host.borrow_mut()
                .open_blueprint(&owner, target.blueprint(), Some("expression"))
        else {
            return;
        };
        let sheet = open.id;
        let events = open.events.clone();
        let kernel = self.kernel.clone();
        cx.spawn(async move |this, cx| {
            while let Ok(event) = events.recv().await {
                match event {
                    SheetEvent::Cancelled => break,
                    SheetEvent::Action(action) if action == "cancel" => break,
                    SheetEvent::Changed { id, .. } if id == "expression" => {
                        let typed = host.borrow().text(sheet, "expression");
                        let (text, bad) = status(&typed);
                        host.borrow_mut().describe(
                            sheet,
                            "expression",
                            &text,
                            if bad { danger } else { muted },
                        );
                        // The place the parser stopped, underlined in the editor.
                        host.borrow_mut().mark(
                            sheet,
                            "expression",
                            bad.then(|| problem_at(&typed)).flatten(),
                            danger,
                        );
                        host.borrow_mut().enable(sheet, "apply", !bad);
                    }
                    SheetEvent::Action(action) if action == "apply" => {
                        let revision = this
                            .read_with(cx, |v, _| v.published.as_ref().map(|p| p.revision()))
                            .ok()
                            .flatten();
                        let typed = host.borrow().text(sheet, "expression");
                        let call = match target.apply(&typed, revision) {
                            Ok(Some(call)) => call,
                            Ok(None) => break,
                            Err(problem) => {
                                host.borrow_mut()
                                    .describe(sheet, "expression", &problem, danger);
                                host.borrow_mut().enable(sheet, "apply", false);
                                continue;
                            }
                        };
                        let pending =
                            kernel.call(&session.project, Request::new(Caller::native(), call));
                        let result = pending.await;
                        let _ = this.update(cx, |v, cx| {
                            match result {
                                Some(Ok(ack)) => {
                                    if let Reply::Throw(error) = ack.reply {
                                        v.message = error.to_string();
                                    }
                                }
                                other => v.edit_failed(other.and_then(Result::err)),
                            }
                            cx.notify();
                        });
                        break;
                    }
                    _ => {}
                }
            }
            host.borrow_mut().close(sheet);
        })
        .detach();
    }
}
