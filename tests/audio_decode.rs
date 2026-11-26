//! Audio decode integration tests (spec 20.1): all target formats. Stock
//! fixtures come from the user's own device (see tests/fixtures/README.md)
//! and live under `tests/fixtures/device-data/`;
//! synthetic fixtures are generated with ffmpeg. A missing fixture skips the
//! case instead of failing (documented exception, spec 20.1).

use capsulad::audio::decode::decode_file;

fn fixture(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/device-data")
        .join(name)
}

fn synthetic(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn decode_path_if_present(
    path: std::path::PathBuf,
    name: &str,
) -> Option<(capsulad::audio::pcm::PcmSpec, Vec<i16>)> {
    if !path.exists() {
        eprintln!("fixture {name} missing; skipping");
        return None;
    }
    Some(decode_file(&path).unwrap_or_else(|e| panic!("{name}: {e}")))
}

fn decode_if_present(name: &str) -> Option<(capsulad::audio::pcm::PcmSpec, Vec<i16>)> {
    decode_path_if_present(fixture(name), name)
}

fn decode_synthetic_if_present(name: &str) -> Option<(capsulad::audio::pcm::PcmSpec, Vec<i16>)> {
    decode_path_if_present(synthetic(name), name)
}

#[test]
fn flac() {
    let Some((spec, data)) = decode_if_present("13_volume_touch.flac") else {
        return;
    };
    assert_eq!(spec.rate, 48000);
    assert_eq!(spec.channels, 1);
    assert!(data.len() > 10_000, "{}", data.len());
}

#[test]
fn mp3() {
    let Some((spec, data)) = decode_if_present("call_connected_070518_01.mp3") else {
        return;
    };
    assert_eq!(spec.rate, 16000);
    assert_eq!(spec.channels, 1);
    assert!(!data.is_empty());
}

#[test]
fn ogg_opus() {
    let Some((spec, data)) = decode_if_present("SPKR_27.opus") else {
        return;
    };
    // Opus decodes at its internal 48 kHz (spec 12.4: PA resamples).
    assert_eq!(spec.rate, 48000);
    assert!(!data.is_empty());
}

#[test]
fn ogg_vorbis() {
    let Some((spec, data)) = decode_synthetic_if_present("generated.ogg") else {
        return;
    };
    assert_eq!(spec.rate, 48000);
    assert_eq!(spec.channels, 2);
    assert!(!data.is_empty());
}

#[test]
fn wav_pcm() {
    let Some((spec, data)) = decode_synthetic_if_present("generated.wav") else {
        return;
    };
    assert_eq!(spec.rate, 44100);
    assert_eq!(spec.channels, 1);
    assert!(data.len() >= 44_000, "{}", data.len());
}

#[test]
fn m4a_aac() {
    let Some((spec, data)) = decode_synthetic_if_present("generated.m4a") else {
        return;
    };
    assert_eq!(spec.rate, 44100);
    assert_eq!(spec.channels, 2);
    assert!(!data.is_empty());
}

#[test]
fn garbage_file_is_clean_error() {
    let dir = std::env::temp_dir().join(format!("capsula-garbage-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("garbage.flac");
    std::fs::write(&p, [0u8, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]).unwrap();
    assert!(
        decode_file(&p).is_err(),
        "garbage must not panic (spec 12.2)"
    );
}

#[test]
fn truncated_flac_is_recoverable_or_error() {
    // Truncate a real fixture mid-stream: decoder must not panic; it either
    // errors or decodes a prefix (spec 12.2 step 8).
    let src = fixture("13_volume_touch.flac");
    if !src.exists() {
        eprintln!("fixture missing; skipping");
        return;
    }
    let data = std::fs::read(&src).unwrap();
    let cut = &data[..data.len() / 2];
    let dir = std::env::temp_dir().join(format!("capsula-trunc-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("truncated.flac");
    std::fs::write(&p, cut).unwrap();
    let _ = decode_file(&p);
}
