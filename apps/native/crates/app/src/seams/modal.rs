//! Modal ownership across platform shells. The shell owns placement, dimming,
//! focus capture and close interaction; product code owns the content.

use crate::seams::window::WindowRef;
use std::rc::Rc;

/// GPUI elements are frame-owned. Modal content is therefore a small
/// regenerating factory: platform shells may ask for a fresh tree whenever
/// their own frame needs one.
pub type ModalContentFactory = Rc<dyn Fn() -> gpui::AnyElement>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ModalId(pub u64);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModalPlacement {
    Sheet(WindowRef),
    Centered(WindowRef),
}

impl ModalPlacement {
    pub fn owner(&self) -> &WindowRef {
        match self {
            Self::Sheet(owner) | Self::Centered(owner) => owner,
        }
    }
}

pub trait ModalHost {
    fn reserve(&mut self, placement: ModalPlacement) -> ModalId;
    fn present(&mut self, id: ModalId, content: ModalContentFactory, cx: &mut gpui::App);
    fn update(&mut self, id: ModalId, content: ModalContentFactory, cx: &mut gpui::App);
    fn dismiss(&mut self, id: ModalId, cx: &mut gpui::App);
    fn active(&self, owner: &WindowRef) -> Option<ModalId>;
}
