//! Every Aero-eval fixture layer carries the transform block, and planning a
//! fixture leaves no layer failure.
//!
//! A layer's channels are read as `L.p[key]` (`PM.ev`), and [`plan`] mirrors
//! it: [`Evaluator::ev_key`](pm_eval::Evaluator::ev_key) throws
//! `TypeError: Cannot read properties of undefined (reading 'opacity')` for a
//! layer without `p`, and the layer never draws. The fixtures once left `p` out
//! on the belief that the kernel filled it in on open; nothing does, so every
//! fixture reported that failure — `chart-plate.pmv` included, whose only layer
//! is the plate. These tests pin the data and the frame that read it.
use crate::plan::{BuildOptions, build_with};
use pm_model::container::{ReadOptions, read_container_bytes};
use pm_model::{Document, NodeKind};
use std::path::{Path, PathBuf};

/// `baseLayer`'s planar channels at their defaults, centred in the 1280 × 720
/// composition the fixture generator draws.
fn planar(w: f64, h: f64) -> [(&'static str, f64); 9] {
    [
        ("anchor.x", 0.),
        ("anchor.y", 0.),
        ("position.x", w / 2.),
        ("position.y", h / 2.),
        ("scale.x", 100.),
        ("scale.y", 100.),
        ("rotation", 0.),
        ("opacity", 100.),
        ("skew", 0.),
    ]
}

fn three_d() -> [(&'static str, f64); 11] {
    [
        ("anchor.z", 0.),
        ("dofBlur", 0.),
        ("dofFocus", 0.),
        ("orientation.x", 0.),
        ("orientation.y", 0.),
        ("orientation.z", 0.),
        ("perspective", 50.),
        ("position.z", 0.),
        ("rotation.x", 0.),
        ("rotation.y", 0.),
        ("scale.z", 100.),
    ]
}

fn fixtures() -> Vec<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../apps/native/crates/aero-eval/data/fixtures/projects");
    let mut paths: Vec<_> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "pmv"))
        .collect();
    paths.sort();
    assert!(!paths.is_empty(), "{paths:?}");
    paths
}

/// The project of a fixture and its embedded media, written where the plan's
/// asset resolver can read them.
struct Fixture {
    name: String,
    document: Document,
    comp: String,
    size: (u32, u32),
    duration: f64,
    media: crate::MapResolver,
    /// Holds the written media files for as long as the fixture is planned.
    #[allow(dead_code)]
    scratch: tempfile::TempDir,
}

fn fixture(path: &Path) -> Fixture {
    let bytes = std::fs::read(path).unwrap();
    let container = read_container_bytes(
        &bytes,
        ReadOptions {
            verify_media: false,
        },
    )
    .unwrap();
    let project = container
        .project()
        .get("proj")
        .cloned()
        .unwrap_or_else(|| container.project().clone());
    let scratch = tempfile::tempdir().unwrap();
    let mut media = crate::MapResolver::default();
    for record in &container.media {
        let Some(data) = container.media_bytes(&bytes, record) else {
            continue;
        };
        let id = record.id.to_string_lossy();
        let file = scratch.path().join(
            id.chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                .collect::<String>(),
        );
        std::fs::write(&file, data).unwrap();
        media.paths.insert(id, file);
    }
    let number = |key: &str| {
        project
            .get(key)
            .and_then(|v| v.as_f64())
            .unwrap_or_else(|| panic!("{} has no `{key}`", path.display()))
    };
    let comp = project
        .get("compId")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let size = (number("w") as u32, number("h") as u32);
    let duration = number("dur");
    let document = Document::new(Some(project), 1);
    Fixture {
        name: path.file_name().unwrap().to_string_lossy().into_owned(),
        document,
        comp,
        size,
        duration,
        media,
        scratch,
    }
}

#[test]
fn every_fixture_layer_carries_its_transform_channels() {
    for path in fixtures() {
        let f = fixture(&path);
        let comp = pm_eval::Comp::resolve(&f.document, &f.comp).unwrap();
        let (w, h) = (f64::from(f.size.0), f64::from(f.size.1));
        let layers = comp.layers();
        assert!(!layers.is_empty(), "{} has no layers", f.name);
        for layer in layers {
            if crate::js::layer_type(layer) == "audio" {
                continue;
            }
            let id = crate::js::layer_id(layer);
            let p = pm_eval::node::member(Some(layer), "p")
                .filter(|p| matches!(p.kind(), NodeKind::Object(_)));
            let Some(p) = p else {
                panic!("{} layer {id}: no `p`; reading any channel throws", f.name);
            };
            for (key, expected) in planar(w, h).into_iter().chain(three_d()) {
                let channel = pm_eval::node::member(Some(p), key)
                    .unwrap_or_else(|| panic!("{} layer {id}: no `p.{key}`", f.name));
                let v = pm_eval::node::get(channel, b"v").to_js().to_number();
                assert_eq!(v, expected, "{} layer {id}: `p.{key}` v", f.name);
                let keys = pm_eval::node::array(pm_eval::node::member(Some(channel), "kf"));
                assert!(
                    keys.is_some_and(|keys| keys.is_empty()),
                    "{} layer {id}: `p.{key}` is static",
                    f.name
                );
                assert!(
                    pm_eval::node::member(Some(channel), "expr").is_some_and(|e| pm_eval::node::is_nullish(Some(e))),
                    "{} layer {id}: `p.{key}` carries no expression",
                    f.name
                );
            }
            assert_eq!(
                pm_eval::node::for_in_keys(Some(p)).len(),
                20,
                "{} layer {id}: channel count",
                f.name
            );
        }
    }
}

/// The times the planning test samples: the start, the middle, and one inside
/// each enabled layer's visible interval, so no layer's channels go unread.
/// `interview.pmv` is why: its six layers cover 0–10 s, and the start and
/// middle alone would plan only Takes 1 and 2.
fn sample_times(f: &Fixture) -> Vec<f64> {
    let mut times = vec![0., f.duration / 2.];
    let comp = pm_eval::Comp::resolve(&f.document, &f.comp).unwrap();
    for layer in comp.layers() {
        let enabled = pm_eval::node::member(Some(layer), "on")
            .is_none_or(|on| !matches!(on.kind(), NodeKind::Bool(false)));
        let from = pm_eval::node::get(layer, b"from").to_js().to_number();
        let dur = pm_eval::node::get(layer, b"dur").to_js().to_number();
        if !enabled || !(from.is_finite() && dur.is_finite()) || dur <= 0. {
            continue;
        }
        // Inside the layer's own interval first, then inside the composition:
        // a layer that starts after the composition ends is never on screen.
        let mid = (from + dur / 2.).min(from + dur - 1e-3).max(from);
        if mid < f.duration {
            times.push(mid.max(0.));
        }
    }
    times.sort_by(f64::total_cmp);
    times.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
    times
}

/// The read that failed on the plate, before anything else about a layer is
/// read: the frame's plan reports no layer failure, sampled where every
/// enabled layer is drawn.
#[test]
fn every_fixture_plans_without_a_layer_failure() {
    for path in fixtures() {
        let f = fixture(&path);
        let comp = pm_eval::Comp::resolve(&f.document, &f.comp).unwrap();
        let mut evaluator = pm_eval::Evaluator::new();
        let mut draws = 0;
        for time in sample_times(&f) {
            let (plan, build) = build_with(
                &mut evaluator,
                &comp,
                &comp,
                time,
                f.size.0,
                f.size.1,
                (1., 1.),
                &f.media,
                None,
                crate::scene3d::Options3d::default(),
                None,
                BuildOptions::default(),
                None,
            );
            assert!(
                build.failures.is_empty(),
                "{} at {time}s: {:#?}",
                f.name,
                build.failures
            );
            // Two routings are this harness's own doing and are expected: text
            // content needs the host's font context (`Feature::Text`), and the
            // effects of a fixture are prepared by a host this build is not
            // given (`Feature::Effects`). Any other routing is a layer this
            // test exists to plan, so it fails here.
            for unsupported in &build.unsupported {
                let id = unsupported.layer.clone().unwrap_or_default();
                let layer = comp
                    .layers()
                    .iter()
                    .find(|layer| crate::js::layer_id(layer) == id);
                let expected = match &unsupported.feature {
                    crate::Feature::Text(_) => {
                        layer.is_some_and(|layer| crate::js::layer_type(layer) == "text")
                    }
                    crate::Feature::Effects => layer.is_some_and(|layer| {
                        pm_eval::node::array(pm_eval::node::member(Some(layer), "fx"))
                            .is_some_and(|fx| !fx.is_empty())
                    }),
                    _ => false,
                };
                assert!(
                    expected,
                    "{} at {time}s routes {:?} of layer {:?}",
                    f.name, unsupported.feature, unsupported.layer
                );
            }
            // Every layer that is on screen at this time must be accounted for:
            // drawn, or routed as one of the two above. A layer that is active
            // and neither is the silent skip this test exists to catch.
            let drawn: Vec<String> = plan
                .draws
                .iter()
                .map(|draw| draw.layer.clone())
                .collect();
            let routed: Vec<String> = build
                .unsupported
                .iter()
                .filter_map(|unsupported| unsupported.layer.clone())
                .collect();
            draws += plan.draws.len();
            for layer in comp.layers() {
                if crate::js::layer_type(layer) == "audio" {
                    continue;
                }
                let id = crate::js::layer_id(layer);
                // An error here is a layer this test cannot account for, not a
                // layer that is off screen.
                if !evaluator
                    .active(&comp, Some(layer), time)
                    .expect("layer activity")
                {
                    continue;
                }
                assert!(
                    drawn.contains(&id) || routed.contains(&id),
                    "{} at {time}s leaves layer {id} neither drawn nor routed",
                    f.name
                );
            }
        }
        // `chart-mono.pmv` is the one fixture with no drawable layer: its single
        // layer carries an effect, and without an effect host that layer is
        // refused before any quad is built. Every other fixture must draw.
        let drawable = comp.layers().iter().any(|layer| {
            crate::js::layer_type(layer) != "audio"
                && pm_eval::node::array(pm_eval::node::member(Some(layer), "fx"))
                    .is_none_or(|fx| fx.is_empty())
        });
        if drawable {
            assert!(draws > 0, "{} planned no draw at any sampled time", f.name);
        }
    }
}
