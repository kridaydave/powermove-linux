//! Linux compile-closure extension state. Hosting is capability-gated off, so
//! this type stores only the resource snapshot and inert project records.
use pm_engine_service::resources::ResourceSnapshot;
use std::sync::Arc;

pub struct Extensions {
    pub resources: Arc<ResourceSnapshot>,
}

impl Default for Extensions {
    fn default() -> Self {
        Self {
            resources: Arc::new(ResourceSnapshot::default()),
        }
    }
}

pub fn hosting_available() -> bool {
    false
}

pub fn unavailable_reason() -> &'static str {
    crate::seams::extensions::LINUX_UNAVAILABLE
}
