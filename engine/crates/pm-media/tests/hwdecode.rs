//! Linux hardware decode conformance. These tests skip cleanly on hosts
//! without a working CUDA/NVDEC or VA-API device.
#![cfg(target_os = "linux")]

use pm_media::decode::service::{DecodeService, MediaSource, ServiceConfig};
use pm_media::decode::Backend;
use pm_media::frame::{DecodedFrame, Pixels};
use pm_media::vt::DecodePurpose;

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

#[test]
fn hardware_decode_matches_software_frame_hashes() {
    let fixture = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
    let path = fixture.join("h264-aac.mov");
    if !path.exists() {
        eprintln!("SKIP hardware decode: fixture is unavailable");
        return;
    }
    let src = MediaSource::open(&path).unwrap();
    let svc = DecodeService::new(ServiceConfig {
        cache_bytes: 0,
        ..Default::default()
    });
    let mut hw = match svc.session_with(&src, 1, DecodePurpose::Display, Some(Backend::FfmpegHw)) {
        Ok(s) if s.info().backend == Backend::FfmpegHw => s,
        _ => {
            eprintln!("SKIP hardware decode: no probed CUDA/NVDEC or VA-API decoder");
            return;
        }
    };
    let mut sw = svc
        .session_with(&src, 2, DecodePurpose::Display, Some(Backend::Ffmpeg))
        .unwrap();
    assert!(hw.info().hardware);
    for n in 0..5.min(src.index.frames.len()) {
        let a = sw.frame(n).unwrap();
        let b = hw.frame(n).unwrap();
        assert_eq!(a.format, b.format, "frame {n} format");
        assert_eq!(hash_frame(&a), hash_frame(&b), "frame {n} pixels");
    }
}
