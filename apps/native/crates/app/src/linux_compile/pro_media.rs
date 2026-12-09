//! Linux compile-closure pro-media state. Generation is intentionally
//! unimplemented until M3; state needed by project/session logic is kept.
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

pub enum Event {
    Renditions,
    Other,
}

pub struct ProMedia {
    profile: PathBuf,
    objects: PathBuf,
    pub event_receiver: async_channel::Receiver<Event>,
    #[allow(dead_code)]
    activity: Arc<AtomicBool>,
}

impl ProMedia {
    pub fn new(profile: PathBuf, objects: PathBuf, activity: Arc<AtomicBool>) -> Self {
        let (_sender, event_receiver) = async_channel::unbounded();
        Self { profile, objects, event_receiver, activity }
    }
    pub fn objects(&self) -> &Path { &self.objects }
    pub fn profile(&self) -> &Path { &self.profile }
    pub fn unimplemented_generation() -> &'static str {
        "Pro media generation is not implemented in this Linux build yet"
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MediaPassDone;
