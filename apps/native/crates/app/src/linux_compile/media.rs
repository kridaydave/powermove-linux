use std::path::{Path, PathBuf};
pub fn cache_root(profile: &Path) -> PathBuf { profile.join("media-cache") }
pub fn objects_dir(profile: &Path) -> PathBuf { cache_root(profile).join("objects") }
