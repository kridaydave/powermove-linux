//! Per-user directory resolution.
//!
//! Linux follows the XDG Base Directory Specification. A relative or empty
//! `XDG_*_HOME` value is invalid and falls back to the specification's
//! `HOME` default; these functions return `None` when no absolute home is
//! available rather than inventing a location.

use std::ffi::OsStr;
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Base {
    Config,
    Cache,
    Data,
}

impl Base {
    fn variable(self) -> &'static str {
        match self {
            Self::Config => "XDG_CONFIG_HOME",
            Self::Cache => "XDG_CACHE_HOME",
            Self::Data => "XDG_DATA_HOME",
        }
    }

    fn fallback(self) -> &'static str {
        match self {
            Self::Config => ".config",
            Self::Cache => ".cache",
            Self::Data => ".local/share",
        }
    }
}

fn absolute(path: PathBuf) -> Option<PathBuf> {
    (path.is_absolute() && !path.as_os_str().is_empty()).then_some(path)
}

fn resolve(base: Base, xdg: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf> {
    if let Some(path) = xdg.map(PathBuf::from).and_then(absolute) {
        return Some(path);
    }
    absolute(PathBuf::from(home?)).map(|home| home.join(base.fallback()))
}

/// The XDG base directory for `base`, without Powermove's folder appended.
pub fn base_dir(base: Base) -> Option<PathBuf> {
    resolve(
        base,
        std::env::var_os(base.variable()).as_deref(),
        std::env::var_os("HOME").as_deref(),
    )
}

/// `base`/`app`, for example `$XDG_CACHE_HOME/powermove` on Linux.
pub fn app_dir(base: Base, app: &str) -> Option<PathBuf> {
    base_dir(base).map(|base| base.join(app))
}

pub fn config_dir(app: &str) -> Option<PathBuf> {
    app_dir(Base::Config, app)
}

pub fn cache_dir(app: &str) -> Option<PathBuf> {
    app_dir(Base::Cache, app)
}

pub fn data_dir(app: &str) -> Option<PathBuf> {
    app_dir(Base::Data, app)
}

#[cfg(target_os = "linux")]
fn system_binary(name: &str) -> PathBuf {
    std::env::var_os("PATH")
        .into_iter()
        .flat_map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>())
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from(name))
}

/// The FFmpeg binary Powermove's tests and native media tools use.
///
/// `PM_FFMPEG_DIR` is the root of a custom toolchain (`bin/ffmpeg` under
/// it). Linux uses a custom toolchain cached in XDG when present and the
/// system executable otherwise; macOS keeps its existing Library cache.
pub fn ffmpeg_binary() -> PathBuf {
    if let Some(root) = std::env::var_os("PM_FFMPEG_DIR") {
        return PathBuf::from(root).join("bin/ffmpeg");
    }
    #[cfg(target_os = "macos")]
    {
        return PathBuf::from(std::env::var("HOME").unwrap())
            .join("Library/Caches/powermove-engine/ffmpeg/out/bin/ffmpeg");
    }
    #[cfg(target_os = "linux")]
    {
        let cached = cache_dir("powermove").map(|path| path.join("ffmpeg/out/bin/ffmpeg"));
        return cached
            .filter(|path| path.is_file())
            .unwrap_or_else(|| system_binary("ffmpeg"));
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        PathBuf::from("ffmpeg")
    }
}

/// The FFprobe binary paired with [`ffmpeg_binary`].
pub fn ffprobe_binary() -> PathBuf {
    if let Some(root) = std::env::var_os("PM_FFMPEG_DIR") {
        return PathBuf::from(root).join("bin/ffprobe");
    }
    #[cfg(target_os = "macos")]
    {
        return PathBuf::from(std::env::var("HOME").unwrap())
            .join("Library/Caches/powermove-engine/ffmpeg/out/bin/ffprobe");
    }
    #[cfg(target_os = "linux")]
    {
        let cached = cache_dir("powermove").map(|path| path.join("ffmpeg/out/bin/ffprobe"));
        return cached
            .filter(|path| path.is_file())
            .unwrap_or_else(|| system_binary("ffprobe"));
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        PathBuf::from("ffprobe")
    }
}

/// The engine corpus root (`None` when no home directory is known).
pub fn engine_corpus_dir() -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        data_dir("powermove").map(|path| path.join("Powermove Engine Corpus"))
    }
    #[cfg(not(target_os = "linux"))]
    {
        std::env::var_os("HOME").map(|home| {
            PathBuf::from(home).join("Library/Application Support/Powermove Engine Corpus")
        })
    }
}

/// The generated media corpus cache (`None` when no home directory is known).
pub fn media_corpus_dir() -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        cache_dir("powermove").map(|path| path.join("media-corpus"))
    }
    #[cfg(not(target_os = "linux"))]
    {
        std::env::var_os("HOME")
            .map(|home| PathBuf::from(home).join("Library/Caches/powermove-engine/media-corpus"))
    }
}

/// The generated 3D model corpus cache (`None` when no home directory is known).
pub fn model_corpus_dir() -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        cache_dir("powermove").map(|path| path.join("model-corpus"))
    }
    #[cfg(not(target_os = "linux"))]
    {
        std::env::var_os("HOME")
            .map(|home| PathBuf::from(home).join("Library/Caches/powermove-engine/model-corpus"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    #[test]
    fn resolution_uses_xdg_defaults_and_rejects_relative_paths() {
        let home = Some(OsStr::new("/home/person"));
        assert_eq!(
            resolve(Base::Config, None, home),
            Some(PathBuf::from("/home/person/.config"))
        );
        assert_eq!(
            resolve(Base::Cache, None, home),
            Some(PathBuf::from("/home/person/.cache"))
        );
        assert_eq!(
            resolve(Base::Data, None, home),
            Some(PathBuf::from("/home/person/.local/share"))
        );
        assert_eq!(
            resolve(Base::Config, Some(OsStr::new("/xdg/config")), home),
            Some(PathBuf::from("/xdg/config"))
        );
        assert_eq!(
            resolve(Base::Cache, Some(OsStr::new("relative")), home),
            Some(PathBuf::from("/home/person/.cache"))
        );
        assert_eq!(
            resolve(Base::Data, Some(OsStr::new("")), home),
            Some(PathBuf::from("/home/person/.local/share"))
        );
        assert_eq!(
            resolve(Base::Data, None, Some(OsStr::new("relative"))),
            None
        );
        assert_eq!(resolve(Base::Data, None, None), None);
    }

    #[test]
    fn environment_is_read_for_each_xdg_base() {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = LOCK.lock().unwrap();
        let saved: Vec<_> = ["XDG_CONFIG_HOME", "XDG_CACHE_HOME", "XDG_DATA_HOME", "HOME"]
            .into_iter()
            .map(|key| (key, std::env::var_os(key)))
            .collect();
        let restore = || {
            for (key, value) in &saved {
                unsafe {
                    match value {
                        Some(value) => std::env::set_var(key, value),
                        None => std::env::remove_var(key),
                    }
                }
            }
        };
        unsafe {
            std::env::set_var("HOME", "/home/person");
            std::env::remove_var("XDG_CONFIG_HOME");
            std::env::set_var("XDG_CACHE_HOME", OsString::from("/xdg/cache"));
            std::env::set_var("XDG_DATA_HOME", OsString::from("relative"));
        }
        assert_eq!(
            config_dir("powermove"),
            Some(PathBuf::from("/home/person/.config/powermove"))
        );
        assert_eq!(
            cache_dir("powermove"),
            Some(PathBuf::from("/xdg/cache/powermove"))
        );
        assert_eq!(
            data_dir("powermove"),
            Some(PathBuf::from("/home/person/.local/share/powermove"))
        );
        restore();
    }
}
