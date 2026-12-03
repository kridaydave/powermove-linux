//! Linux hardware decode conformance. These tests skip cleanly on hosts
//! without a working CUDA/NVDEC or VA-API device.
#![cfg(target_os = "linux")]

use pm_media::decode::Backend;
use pm_media::decode::service::{DecodeService, MediaSource, ServiceConfig};
use pm_media::frame::{DecodedFrame, Pixels};
use pm_media::vt::DecodePurpose;
use std::path::PathBuf;

fn linux_fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/linux")
        .join(name)
}

fn hash_frame(f: &DecodedFrame) -> u64 {
    let Pixels::Pool(p) = &f.pixels;
    let mut h = 0xcbf29ce484222325u64;
    for (plane, desc) in p.planes.iter().zip(&f.format.planes) {
        for y in 0..desc.height {
            let bytes = desc.width * usize::from(f.format.bits.div_ceil(8));
            let row = unsafe {
                std::slice::from_raw_parts(
                    plane.slot.ptr().add(plane.offset + y * plane.stride),
                    bytes,
                )
            };
            for b in row {
                h ^= u64::from(*b);
                h = h.wrapping_mul(0x100000001b3);
            }
        }
    }
    h
}

fn compare_hardware_with_software(name: &str, frames: usize) {
    let path = linux_fixture(name);
    if !path.exists() {
        eprintln!("SKIP hardware decode: fixture {name} is unavailable");
        return;
    }
    let src = MediaSource::open(&path).unwrap();
    let svc = DecodeService::new(ServiceConfig {
        cache_bytes: 0,
        ..Default::default()
    });
    let mut hw = match svc.session_with(&src, 1, DecodePurpose::Display, Some(Backend::FfmpegHw)) {
        Ok(s) if s.info().backend == Backend::FfmpegHw => s,
        Ok(_) => {
            eprintln!("SKIP hardware decode: explicit hardware decode is not selected");
            return;
        }
        Err(e) => {
            eprintln!("SKIP hardware decode: no probed CUDA/NVDEC or VA-API decoder ({e})");
            return;
        }
    };
    let mut sw = svc
        .session_with(&src, 2, DecodePurpose::Display, Some(Backend::Ffmpeg))
        .unwrap();
    assert!(hw.info().hardware);
    for n in 0..frames.min(src.index.frames.len()) {
        let a = sw.frame(n).unwrap();
        let b = hw.frame(n).unwrap();
        assert_eq!(
            hw.info().backend,
            Backend::FfmpegHw,
            "{name} frame {n} fell back to software"
        );
        assert_eq!(a.format, b.format, "{name} frame {n} format");
        assert_eq!(hash_frame(&a), hash_frame(&b), "{name} frame {n} pixels");
    }
}

#[test]
fn hardware_decode_matches_software_frame_hashes() {
    compare_hardware_with_software("../h264-aac.mov", 5);
}

#[test]
fn cropped_h264_software_decode_has_visible_size() {
    let src = MediaSource::open(&linux_fixture("h264-crop-top.mp4")).unwrap();
    let svc = DecodeService::new(ServiceConfig {
        cache_bytes: 0,
        ..Default::default()
    });
    let mut sw = svc
        .session_with(&src, 1, DecodePurpose::Display, Some(Backend::Ffmpeg))
        .unwrap();
    let f = sw.frame(0).unwrap();
    assert_eq!((f.format.width, f.format.height), (320, 224));
}

#[test]
fn cropped_h264_hardware_decode_matches_software() {
    compare_hardware_with_software("h264-crop-top.mp4", 3);
}

#[test]
fn left_cropped_h264_software_decode_has_visible_size() {
    let src = MediaSource::open(&linux_fixture("h264-crop-left.mp4")).unwrap();
    let svc = DecodeService::new(ServiceConfig {
        cache_bytes: 0,
        ..Default::default()
    });
    let mut sw = svc
        .session_with(&src, 1, DecodePurpose::Display, Some(Backend::Ffmpeg))
        .unwrap();
    let f = sw.frame(0).unwrap();
    assert_eq!((f.format.width, f.format.height), (320, 240));
}

#[test]
fn left_cropped_h264_hardware_decode_matches_software() {
    compare_hardware_with_software("h264-crop-left.mp4", 3);
}

#[test]
fn a_closed_hardware_session_is_not_returned_to_the_idle_pool() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clip.mov");
    std::fs::copy(linux_fixture("../h264-aac.mov"), &path).unwrap();
    let src = MediaSource::open(&path).unwrap();
    let svc = DecodeService::new(ServiceConfig {
        cache_bytes: 0,
        session_window: 0,
        ..Default::default()
    });
    let mut hw = match svc.session_with(&src, 1, DecodePurpose::Display, Some(Backend::FfmpegHw)) {
        Ok(s) if s.info().backend == Backend::FfmpegHw => s,
        Ok(_) => {
            eprintln!("SKIP hardware recovery: explicit hardware decode is not selected");
            return;
        }
        Err(e) => {
            eprintln!("SKIP hardware recovery: no CUDA/NVDEC or VA-API decoder ({e})");
            return;
        }
    };
    hw.frame(0).unwrap();
    std::fs::write(&path, b"").unwrap();
    let last = src.index.frames.len() - 1;
    assert!(hw.frame(last).is_err());
    drop(hw);
    assert_eq!(
        svc.usage().sessions,
        0,
        "a decoder closed after hardware failure must not become idle"
    );
}

#[test]
fn annexb_layered_hevc_stays_off_hardware_decode() {
    let src = MediaSource::open(&linux_fixture("hevc-alpha.ts")).unwrap();
    assert!(
        pm_media::vt::hevc_extradata_max_layers(&src.extradata) > 1,
        "the MPEG-TS fixture must signal layered HEVC in its Annex B VPS"
    );
    let svc = DecodeService::new(ServiceConfig {
        cache_bytes: 0,
        ..Default::default()
    });
    let session = svc
        .session_with(&src, 1, DecodePurpose::Display, Some(Backend::FfmpegHw))
        .unwrap();
    assert_ne!(
        session.info().backend,
        Backend::FfmpegHw,
        "layered HEVC must decode in software to preserve alpha"
    );
}
