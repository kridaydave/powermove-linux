//! ProRes in Matroska through the software path (section 13).
//!
//! Matroska stores ProRes frames as the payload only: the 8-byte frame header
//! (`frame_size`, `icpf`) a ProRes decoder requires is not in the file, and
//! FFmpeg's own Matroska demuxer restores it per packet. Any backend that
//! reads the blocks itself must restore it too, or the decoder rejects every
//! frame. This is the regression for the software path dropping the first
//! composition frame: nothing decoded at all, so a sequential decode never
//! reached frame 0.
//!
//! The fixture is generated with the distro FFmpeg so the test runs on a
//! runner with no corpus and no GPU (`Backend::Ffmpeg` is asked for by name).

mod common;

use common::ffmpeg_bin;
use pm_media::decode::Backend;
use pm_media::decode::service::{DecodeService, MediaSource, ServiceConfig};
use pm_media::index::Loc;
use pm_media::vt::DecodePurpose;
use std::fs::File;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const FRAMES: usize = 12;

/// A unique picture per frame (testsrc2 animates a counter and moving
/// shapes), so a frame one place off can never hash equal to the right one.
fn generate(dir: &Path) -> PathBuf {
    let out = dir.join("prores-in-matroska.mkv");
    let status = Command::new(ffmpeg_bin())
        .args(["-v", "error", "-nostdin", "-y", "-threads", "4"])
        .args(["-f", "lavfi", "-i", "testsrc2=size=320x180:rate=25"])
        .args(["-frames:v", &FRAMES.to_string()])
        .args(["-c:v", "prores_ks", "-profile:v", "2", "-pix_fmt", "yuv422p10le"])
        .arg(&out)
        .status()
        .expect("run ffmpeg");
    assert!(status.success(), "ffmpeg could not write {}", out.display());
    out
}

/// FFmpeg's own decode of the file, one MD5 per frame in presentation order.
fn framemd5(path: &Path) -> Vec<String> {
    let out = Command::new(ffmpeg_bin())
        .args(["-v", "error", "-nostdin", "-threads", "4"])
        .arg("-i")
        .arg(path)
        .args(["-map", "0:v:0", "-fps_mode", "passthrough", "-f", "framemd5", "-"])
        .output()
        .expect("run ffmpeg");
    assert!(
        out.status.success(),
        "ffmpeg could not decode {}: {}",
        path.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .filter_map(|l| l.rsplit(',').next().map(|h| h.trim().to_string()))
        .collect()
}

#[test]
fn matroska_prores_decodes_from_the_first_composition_frame() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = generate(dir.path());
    let want = framemd5(&path);
    assert_eq!(want.len(), FRAMES, "the fixture did not get every frame");

    let src = MediaSource::open(&path).expect("probe a generated ProRes-in-Matroska file");
    assert_eq!(src.info.codec, "prores");
    assert_eq!(src.index.frames.len(), FRAMES, "indexed presented frames");

    // The fixture must be the headerless shape this test exists for: if the
    // muxer ever stored the 8-byte ProRes frame header itself, this would
    // pass with the restore deleted.
    let Loc::File { offset, .. } = src.index.samples[0].loc else {
        panic!("the fixture's samples are not at file offsets");
    };
    let mut head = [0u8; 8];
    File::open(&path)
        .expect("open the fixture")
        .read_exact_at(&mut head, offset)
        .expect("read the first sample's head");
    assert_ne!(
        &head[4..8],
        b"icpf",
        "the fixture stores ProRes frame headers, so it does not exercise the restore"
    );

    let svc = DecodeService::new(ServiceConfig {
        cache_bytes: 0,
        ..Default::default()
    });
    let mut session = svc
        .session_with(&src, 1, DecodePurpose::Display, Some(Backend::Ffmpeg))
        .expect("open the software decoder");
    assert_eq!(
        session.info().backend,
        Backend::Ffmpeg,
        "the software path this test covers did not open"
    );
    let mut got = vec![];
    for n in 0..FRAMES {
        let frame = session
            .frame(n)
            .unwrap_or_else(|e| panic!("sequential decode of frame {n}: {e}"));
        got.push(frame.md5_hex().expect("hash a decoded frame"));
    }
    assert_eq!(
        got[0], want[0],
        "the first decoded frame is not the first composition frame"
    );
    for (n, (a, b)) in got.iter().zip(&want).enumerate() {
        assert_eq!(a, b, "frame {n} of a sequential decode differs from FFmpeg's");
    }
}
