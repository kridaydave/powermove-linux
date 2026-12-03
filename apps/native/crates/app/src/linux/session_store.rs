//! Small persisted record of Linux project windows.
use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

const VERSION: u32 = 1;
const LIMIT: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum StoredProject {
    File { path: PathBuf },
    Library { id: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredWindow {
    pub project: StoredProject,
}

#[derive(Serialize, Deserialize)]
struct StoredWindows {
    version: u32,
    windows: Vec<StoredWindow>,
}

pub fn load(profile: &Path) -> Vec<StoredWindow> {
    let Ok(bytes) = std::fs::read(path(profile)) else {
        return Vec::new();
    };
    let Ok(stored) = serde_json::from_slice::<StoredWindows>(&bytes) else {
        return Vec::new();
    };
    if stored.version != VERSION {
        return Vec::new();
    }
    validate(stored.windows)
}

pub fn save(profile: &Path, windows: &[StoredWindow]) -> Result<()> {
    std::fs::create_dir_all(profile)?;
    let windows = validate(windows.to_vec());
    let body = serde_json::to_vec_pretty(&StoredWindows {
        version: VERSION,
        windows,
    })?;
    let target = path(profile);
    let temporary = profile.join("windows.json.tmp");
    std::fs::write(&temporary, body)?;
    std::fs::rename(&temporary, &target)
        .with_context(|| format!("Could not store {}", target.display()))?;
    Ok(())
}

fn path(profile: &Path) -> PathBuf {
    profile.join("windows.json")
}

fn validate(windows: Vec<StoredWindow>) -> Vec<StoredWindow> {
    let mut seen = HashSet::new();
    windows
        .into_iter()
        .filter(|window| {
            let key = match &window.project {
                StoredProject::File { path } => format!("file:{}", path.display()),
                StoredProject::Library { id } => format!("library:{id}"),
            };
            !key.ends_with(':') && seen.insert(key)
        })
        .take(LIMIT)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tempdir(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "pm-a8-windows-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn window_records_round_trip() {
        let profile = tempdir("roundtrip");
        let windows = vec![
            StoredWindow {
                project: StoredProject::File {
                    path: PathBuf::from("/tmp/a.pmv"),
                },
            },
            StoredWindow {
                project: StoredProject::Library {
                    id: "P-library".into(),
                },
            },
        ];
        save(&profile, &windows).unwrap();
        assert_eq!(load(&profile), windows);
    }

    #[test]
    fn duplicate_records_are_removed_and_corruption_is_empty() {
        let profile = tempdir("validate");
        let window = StoredWindow {
            project: StoredProject::Library {
                id: "P-same".into(),
            },
        };
        save(&profile, &[window.clone(), window.clone()]).unwrap();
        assert_eq!(load(&profile), vec![window]);
        std::fs::write(profile.join("windows.json"), b"not json").unwrap();
        assert!(load(&profile).is_empty());
    }
}
