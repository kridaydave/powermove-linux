//! Native kernel-backed panels shared with the macOS session shell.
use super::Editor;
use crate::notes_panel::NotesPanelController;
use gpui::{AnyElement, Context, Window};
use pm_kernel::{KernelHandle, Published};
use std::sync::Arc;

impl NotesPanelController for Editor {
    fn notes_kernel(&self) -> KernelHandle {
        self.kernel.clone()
    }

    fn notes_published(&self) -> Option<Arc<Published>> {
        self.published.clone()
    }

    fn notes_tokens(&self) -> pm_design::Tokens {
        pm_shell::scale().clone()
    }

    fn notes_state(&mut self) -> &mut crate::notes_panel::State {
        &mut self.notes
    }
}

impl Editor {
    pub(super) fn notes_panel(
        &mut self,
        id: &str,
        bounds: pm_shell::layout::Rect,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        crate::notes_panel::panel(self, id, bounds, window, cx)
    }
}
