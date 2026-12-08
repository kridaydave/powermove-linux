//! Ownership of files a platform drop materialized for Powermove.
//!
//! A path outside the drop store is stable and needs no lease. Files inside a
//! materialized drop have one owner: the drop handler hands the exact paths to
//! [`FileDrops::lease_for_paths`], the owner keeps only the files the durable
//! import registers, and dropping the owner removes the rest.

use std::path::{Path, PathBuf};
use std::sync::Arc;

/// One file drop lease, independent of the platform object that created it.
pub trait DropLease: std::fmt::Debug + Send + Sync {
    /// Whether this lease owns `path`.
    fn owns(&self, path: &Path) -> bool;
    /// Keep only the paths this lease owns once it is dropped.
    fn keep(&self, paths: &[PathBuf]);
}

/// How the platform supplies drop leases.
pub trait FileDrops {
    fn lease_for_paths(&self, paths: &[PathBuf]) -> Option<Arc<dyn DropLease>>;
    /// Remove unfinished materialized transfers once the profile lock is held.
    fn clear_incoming(&self, root: &Path) -> std::io::Result<()>;
}

struct LeaseMedia(Arc<dyn DropLease>);

impl std::fmt::Debug for LeaseMedia {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_tuple("LeaseMedia").field(&self.0).finish()
    }
}

impl pm_builtins::media_import::ReceivedMedia for LeaseMedia {
    fn owns(&self, path: &Path) -> bool {
        self.0.owns(path)
    }

    fn keep(&self, paths: &[PathBuf]) {
        self.0.keep(paths);
    }
}

/// Adapt a platform lease to the import worker's file-retention interface.
pub(crate) fn lease_as_media(
    lease: Arc<dyn DropLease>,
) -> Arc<dyn pm_builtins::media_import::ReceivedMedia> {
    Arc::new(LeaseMedia(lease))
}

#[cfg(target_os = "macos")]
mod macos {
    use super::{DropLease, FileDrops};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    impl DropLease for gpui_macos::ReceivedDrop {
        fn owns(&self, path: &Path) -> bool {
            gpui_macos::ReceivedDrop::owns(self, path)
        }

        fn keep(&self, paths: &[PathBuf]) {
            gpui_macos::ReceivedDrop::keep(self, paths);
        }
    }

    /// The LaunchServices/GPUI drop store on macOS.
    #[derive(Clone, Copy, Debug, Default)]
    pub(crate) struct MacFileDrops;

    impl FileDrops for MacFileDrops {
        fn lease_for_paths(&self, paths: &[PathBuf]) -> Option<Arc<dyn DropLease>> {
            gpui_macos::ReceivedDrop::for_paths(paths)
                .map(|drop| Arc::new(drop) as Arc<dyn DropLease>)
        }

        fn clear_incoming(&self, root: &Path) -> std::io::Result<()> {
            gpui_macos::clear_incoming_drops(root)
        }
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::{DropLease, FileDrops};
    use std::collections::{HashMap, HashSet};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex, Weak};

    static RECEIVED: std::sync::LazyLock<Mutex<HashMap<PathBuf, Weak<MaterializedFiles>>>> =
        std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

    /// The Linux drop store. Stable filesystem paths have no lease; files a
    /// portal/desktop drop copies into the profile do.
    #[derive(Clone, Copy, Debug, Default)]
    pub(crate) struct LinuxFileDrops;

    impl FileDrops for LinuxFileDrops {
        fn lease_for_paths(&self, paths: &[PathBuf]) -> Option<Arc<dyn DropLease>> {
            let files = RECEIVED.lock().unwrap();
            paths.iter().find_map(|path| {
                files
                    .get(path)?
                    .upgrade()
                    .map(|files| Arc::new(MaterializedDrop(files)) as Arc<dyn DropLease>)
            })
        }

        fn clear_incoming(&self, root: &Path) -> std::io::Result<()> {
            match fs::remove_dir_all(root.join(".incoming")) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                result => result,
            }
        }
    }

    /// Publish files already copied under `root` as one materialized drop.
    /// The returned owner is the only strong owner; dropping it removes every
    /// copied path it did not keep.
    pub(crate) fn publish_materialized(
        root: PathBuf,
        paths: Vec<PathBuf>,
    ) -> std::io::Result<Arc<dyn DropLease>> {
        for path in &paths {
            if !path.starts_with(&root) {
                return Err(std::io::Error::other(
                    "A materialized drop file is outside its root",
                ));
            }
        }
        let files = Arc::new(MaterializedFiles {
            root,
            paths,
            retained: Mutex::new(HashSet::new()),
        });
        let mut registered = RECEIVED.lock().unwrap();
        for path in &files.paths {
            registered.insert(path.clone(), Arc::downgrade(&files));
        }
        Ok(Arc::new(MaterializedDrop(files)))
    }

    struct MaterializedFiles {
        root: PathBuf,
        paths: Vec<PathBuf>,
        retained: Mutex<HashSet<PathBuf>>,
    }

    #[derive(Clone)]
    struct MaterializedDrop(Arc<MaterializedFiles>);

    impl std::fmt::Debug for MaterializedDrop {
        fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter
                .debug_tuple("MaterializedDrop")
                .field(&self.0.paths)
                .finish()
        }
    }

    impl DropLease for MaterializedDrop {
        fn owns(&self, path: &Path) -> bool {
            self.0.paths.iter().any(|owned| owned == path)
        }

        fn keep(&self, paths: &[PathBuf]) {
            self.0
                .retained
                .lock()
                .unwrap()
                .extend(paths.iter().filter(|path| self.owns(path)).cloned());
        }
    }

    impl Drop for MaterializedFiles {
        fn drop(&mut self) {
            {
                let mut registered = RECEIVED.lock().unwrap();
                for path in &self.paths {
                    registered.remove(path);
                }
            }
            let retained = std::mem::take(self.retained.get_mut().unwrap());
            if retained.is_empty() {
                let _ = fs::remove_dir_all(&self.root);
            } else {
                remove_unregistered(&self.root, &retained);
            }
        }
    }

    fn remove_unregistered(dir: &Path, retained: &HashSet<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                if retained.iter().any(|file| file.starts_with(&path)) {
                    remove_unregistered(&path, retained);
                } else {
                    let _ = fs::remove_dir_all(path);
                }
            } else if !retained.contains(&path) {
                let _ = fs::remove_file(path);
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::seams::file_drop::FileDrops;

        fn write(root: &Path, name: &str) -> PathBuf {
            let path = root.join(name);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(&path, name).unwrap();
            path
        }

        #[test]
        fn a_stable_path_has_no_lease_and_a_noop_keep_is_harmless() {
            let root =
                std::env::temp_dir().join(format!("pm-filedrop-stable-{}", std::process::id()));
            let path = write(&root, "stable.mov");
            assert!(LinuxFileDrops.lease_for_paths(&[path.clone()]).is_none());
            assert!(path.is_file());
            let _ = fs::remove_dir_all(root);
        }

        #[test]
        fn a_materialized_drop_keeps_only_registered_files() {
            let root = std::env::temp_dir().join(format!(
                "pm-filedrop-materialized-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            let kept = write(&root, "nested/kept.png");
            let dropped = write(&root, "dropped.png");
            let lease =
                publish_materialized(root.clone(), vec![kept.clone(), dropped.clone()]).unwrap();
            let second = LinuxFileDrops
                .lease_for_paths(&[dropped.clone()])
                .expect("the exact drop path resolves its owner");
            assert!(second.owns(&kept));
            assert!(second.owns(&dropped));
            lease.keep(&[kept.clone()]);
            drop(second);
            drop(lease);
            assert!(kept.is_file());
            assert!(!dropped.exists());
            assert!(root.exists());
            assert!(LinuxFileDrops.lease_for_paths(&[kept.clone()]).is_none());
            let _ = fs::remove_dir_all(root);
        }

        #[test]
        fn a_materialized_drop_without_retained_files_removes_the_tree() {
            let root = std::env::temp_dir().join(format!(
                "pm-filedrop-unretained-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            let first = write(&root, "a.mov");
            let nested = write(&root, "frames/0001.png");
            let lease = publish_materialized(root.clone(), vec![first.clone(), nested]).unwrap();
            drop(lease);
            assert!(!root.exists());
            assert!(!first.exists());
        }
    }
}

#[cfg(target_os = "linux")]
#[allow(unused_imports)]
pub(crate) use linux::{LinuxFileDrops as SystemFileDrops, publish_materialized};
#[cfg(target_os = "macos")]
pub(crate) use macos::MacFileDrops as SystemFileDrops;

/// The process drop store for the active platform.
pub(crate) fn system_file_drops() -> SystemFileDrops {
    SystemFileDrops
}
