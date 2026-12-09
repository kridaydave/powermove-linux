use std::{cell::RefCell, rc::Rc};
/// The last store built and what it was built from: the kernel state
/// revision and the project's published workspace.
#[derive(Default)]
pub struct Cache(pub(crate) RefCell<Option<(u64, Option<pm_model::Value>, Rc<pm_shell::workspace::Store>)>>);
