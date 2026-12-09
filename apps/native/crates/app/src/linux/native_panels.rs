//! Native kernel-backed panels shared with the macOS session shell.
use super::Editor;
use crate::{
    notes_panel::NotesPanelController,
    perf_panel::{PerfFacts, PerfPanelController},
};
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

impl PerfPanelController for Editor {
    fn perf_tokens(&self) -> pm_design::Tokens {
        pm_shell::scale().clone()
    }

    fn perf_project_open(&self) -> bool {
        self.session.is_some()
    }

    fn perf_state(&mut self) -> &mut crate::perf_panel::State {
        &mut self.perf
    }

    fn perf_facts(&self) -> PerfFacts {
        let playing = self
            .viewer_runtime
            .as_ref()
            .is_some_and(|runtime| runtime.status().playing);
        let layers = self
            .published
            .as_ref()
            .and_then(|published| published.snapshot.root())
            .map(|root| pm_kernel::model::list_layers(root, None).len() as u64)
            .unwrap_or(0);
        PerfFacts {
            playing,
            presented: self.perf_presented,
            frame_ms: self.perf_frame_ms,
            layers,
            keyframes: None,
        }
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

    pub(super) fn perf_panel(&mut self, id: &str, cx: &mut Context<Self>) -> Option<AnyElement> {
        crate::perf_panel::panel(self, id, cx)
    }
}
