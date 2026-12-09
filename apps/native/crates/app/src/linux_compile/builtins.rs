//! Linux compile-closure shell state for the desktop builtins host.
//! Extension execution remains outside the closure; this preserves the host's
//! serializable shell state without starting the macOS builtins runtime.
#[derive(Default)]
pub struct Host {
    pub export_tasks: std::sync::Arc<std::sync::Mutex<pm_promedia::tasks::BackgroundTasks>>,
    pub media_observed: bool,
}
