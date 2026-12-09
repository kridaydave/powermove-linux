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

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct StoredWindowGeometry {
    /// Screen position when the compositor exposes one. Wayland does not, so
    /// truthful records there carry size/fullscreen without a fake position.
    #[serde(default)]
    pub x: Option<f64>,
    #[serde(default)]
    pub y: Option<f64>,
    pub width: f64,
    pub height: f64,
    pub fullscreen: bool,
    #[serde(default)]
    pub maximized: bool,
}

impl StoredWindowGeometry {
    fn valid(self) -> bool {
        let position_valid = match (self.x, self.y) {
            (Some(x), Some(y)) => x.is_finite() && y.is_finite(),
            (None, None) => true,
            _ => false,
        };
        position_valid
            && self.width.is_finite()
            && self.height.is_finite()
            && self.width >= 160.
            && self.height >= 120.
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DisplayFrame {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

fn intersection_area(a: [f64; 4], b: DisplayFrame) -> (f64, f64, f64) {
    let width = (a[0] + a[2]).min(b.x + b.width) - a[0].max(b.x);
    let height = (a[1] + a[3]).min(b.y + b.height) - a[1].max(b.y);
    (
        width.max(0.),
        height.max(0.),
        width.max(0.) * height.max(0.),
    )
}

/// Clamp a saved frame to the currently connected displays. An off-screen
/// frame, or one whose visible part is too small to be useful, is ignored so
/// the caller uses its default centered bounds instead.
pub fn clamp_geometry(
    geometry: StoredWindowGeometry,
    displays: &[DisplayFrame],
) -> Option<StoredWindowGeometry> {
    if !geometry.valid() {
        return None;
    }
    let displays: Vec<_> = displays
        .iter()
        .copied()
        .filter(|display| {
            display.x.is_finite()
                && display.y.is_finite()
                && display.width.is_finite()
                && display.height.is_finite()
                && display.width > 0.
                && display.height > 0.
        })
        .collect();
    if displays.is_empty() {
        return None;
    }
    let max_width = displays
        .iter()
        .map(|display| display.width)
        .fold(0., f64::max);
    let max_height = displays
        .iter()
        .map(|display| display.height)
        .fold(0., f64::max);
    let mut clamped = geometry;
    clamped.width = clamped.width.min(max_width).max(1.);
    clamped.height = clamped.height.min(max_height).max(1.);
    let (Some(x), Some(y)) = (clamped.x, clamped.y) else {
        return Some(clamped);
    };
    let frame = [x, y, clamped.width, clamped.height];
    let Some(display) = displays.iter().max_by(|a, b| {
        intersection_area(frame, **a)
            .2
            .total_cmp(&intersection_area(frame, **b).2)
    }) else {
        return None;
    };
    let (visible_width, visible_height, visible_area) = intersection_area(frame, *display);
    if visible_area <= 0. || visible_width < 32. || visible_height < 32. {
        return None;
    }
    clamped.width = clamped.width.min(display.width);
    clamped.height = clamped.height.min(display.height);
    clamped.x = Some(if clamped.width >= display.width {
        display.x
    } else {
        x.clamp(display.x, display.x + display.width - clamped.width)
    });
    clamped.y = Some(if clamped.height >= display.height {
        display.y
    } else {
        y.clamp(display.y, display.y + display.height - clamped.height)
    });
    Some(clamped)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StoredWindow {
    pub project: StoredProject,
    #[serde(default)]
    pub geometry: Option<StoredWindowGeometry>,
    /// Last popout presentation-window geometry for this project. The popout's
    /// open state is intentionally not restored: it is a presentation surface,
    /// while its size/fullscreen choice is user geometry.
    #[serde(default)]
    pub popout_geometry: Option<StoredWindowGeometry>,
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
        .map(|mut window| {
            if window.geometry.is_some_and(|geometry| !geometry.valid()) {
                window.geometry = None;
            }
            if window
                .popout_geometry
                .is_some_and(|geometry| !geometry.valid())
            {
                window.popout_geometry = None;
            }
            window
        })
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
                geometry: Some(StoredWindowGeometry {
                    x: Some(24.),
                    y: Some(32.),
                    width: 900.,
                    height: 640.,
                    fullscreen: false,
                    maximized: false,
                }),
                popout_geometry: Some(StoredWindowGeometry {
                    x: None,
                    y: None,
                    width: 640.,
                    height: 360.,
                    fullscreen: false,
                    maximized: false,
                }),
            },
            StoredWindow {
                project: StoredProject::Library {
                    id: "P-library".into(),
                },
                geometry: None,
                popout_geometry: None,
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
            geometry: None,
            popout_geometry: None,
        };
        save(&profile, &[window.clone(), window.clone()]).unwrap();
        assert_eq!(load(&profile), vec![window]);
        std::fs::write(profile.join("windows.json"), b"not json").unwrap();
        assert!(load(&profile).is_empty());
    }

    #[test]
    fn geometry_round_trips_and_impossible_geometry_is_dropped() {
        let profile = tempdir("geometry");
        let geometry = StoredWindowGeometry {
            x: Some(120.5),
            y: Some(80.25),
            width: 1188.5,
            height: 768.,
            fullscreen: true,
            maximized: false,
        };
        let mut window = StoredWindow {
            project: StoredProject::Library {
                id: "P-geometry".into(),
            },
            geometry: Some(geometry),
            popout_geometry: None,
        };
        save(&profile, std::slice::from_ref(&window)).unwrap();
        assert_eq!(load(&profile)[0].geometry, Some(geometry));

        window.geometry = Some(StoredWindowGeometry {
            width: 0.,
            ..geometry
        });
        save(&profile, &[window]).unwrap();
        assert_eq!(load(&profile)[0].geometry, None);
    }

    #[test]
    fn geometry_clamps_to_connected_displays_and_drops_offscreen_frames() {
        let display = DisplayFrame {
            x: 0.,
            y: 0.,
            width: 1920.,
            height: 1080.,
        };
        let geometry = StoredWindowGeometry {
            x: Some(1800.),
            y: Some(1000.),
            width: 2400.,
            height: 1200.,
            fullscreen: false,
            maximized: false,
        };
        let clamped = clamp_geometry(geometry, &[display]).unwrap();
        assert_eq!(clamped.width, 1920.);
        assert_eq!(clamped.height, 1080.);
        assert_eq!(clamped.x, Some(0.));
        assert_eq!(clamped.y, Some(0.));

        let inside = StoredWindowGeometry {
            x: Some(1500.),
            y: Some(700.),
            width: 500.,
            height: 400.,
            fullscreen: false,
            maximized: true,
        };
        let clamped = clamp_geometry(inside, &[display]).unwrap();
        assert_eq!(clamped.x, Some(1420.));
        assert_eq!(clamped.y, Some(680.));
        assert!(clamped.maximized);

        let offscreen = StoredWindowGeometry {
            x: Some(5000.),
            y: Some(5000.),
            ..inside
        };
        assert_eq!(clamp_geometry(offscreen, &[display]), None);
        assert_eq!(clamp_geometry(inside, &[]), None);

        let positionless = StoredWindowGeometry {
            x: None,
            y: None,
            ..inside
        };
        assert_eq!(clamp_geometry(positionless, &[display]), Some(positionless));

        let secondary = DisplayFrame {
            x: 1920.,
            y: 0.,
            width: 1280.,
            height: 1024.,
        };
        let wide = StoredWindowGeometry {
            x: Some(2000.),
            y: Some(20.),
            width: 1600.,
            height: 900.,
            fullscreen: false,
            maximized: false,
        };
        let clamped = clamp_geometry(wide, &[display, secondary]).unwrap();
        assert_eq!(clamped.width, secondary.width);
        assert_eq!(clamped.x, Some(secondary.x));
        let chosen_secondary = StoredWindowGeometry {
            x: Some(2100.),
            width: 1500.,
            ..wide
        };
        let clamped = clamp_geometry(chosen_secondary, &[secondary]).unwrap();
        assert_eq!(clamped.width, secondary.width);
        assert_eq!(clamped.x, Some(secondary.x));
    }
}
