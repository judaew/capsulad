//! `capsulad capplay` — standalone file/PCM player (spec 17.4).

use capsulad::config::Config;

#[derive(clap::Parser)]
#[command(
    name = "capsulad capplay",
    about = "Decode and play audio via Symphonia + PulseAudio"
)]
struct Args {
    /// Audio file to play (FLAC/MP3/Ogg/Opus/WAV/M4A).
    file: Option<String>,
    /// Read PCM from stdin instead (raw s16le interleaved).
    #[arg(long)]
    stdin: bool,
    /// Sample rate for --stdin.
    #[arg(long, default_value_t = 48000)]
    rate: u32,
    /// Channels for --stdin.
    #[arg(long, default_value_t = 2)]
    channels: u16,
    /// List supported formats.
    #[arg(long)]
    list_formats: bool,
}

pub fn run(argv: Vec<std::ffi::OsString>) -> i32 {
    let args: Args = clap::Parser::parse_from(argv);
    capsulad::logging::init("warn");
    let cfg = match Config::load() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("capplay: config error: {e}");
            return 2;
        }
    };
    if let Err(e) = run_cmd(&cfg, args) {
        eprintln!("capplay: {e}");
        return 1;
    }
    0
}

fn run_cmd(cfg: &Config, args: Args) -> capsulad::error::CapResult<()> {
    if args.list_formats {
        println!("containers/codecs (Symphonia, pure Rust):");
        println!("  flac, mp3, ogg-vorbis, ogg-opus (symphonia-opus), wav/pcm, m4a-aac-lc, alac");
        println!("pulse library: {}", cfg.lib_pulse_simple);
        return Ok(());
    }
    if args.stdin {
        use std::io::Read;
        let mut data = Vec::new();
        std::io::stdin().read_to_end(&mut data)?;
        let spec = capsulad::audio::pcm::PcmSpec {
            rate: args.rate,
            channels: args.channels,
        };
        capsulad::audio::pcm::validate_spec(spec)?;
        let chunk = capsulad::audio::pcm::PcmChunk {
            spec,
            data: to_i16(&data),
        };
        let pa = capsulad::audio::pulse::PulseSimple::open(cfg, spec, "capplay-stdin")?;
        pa.write_chunk(&chunk)?;
        pa.drain()?;
        return Ok(());
    }
    let Some(file) = args.file else {
        eprintln!("capplay: provide a file, --stdin or --list-formats");
        std::process::exit(2);
    };
    let path = std::path::Path::new(&file);
    let (spec, data) = capsulad::audio::decode::decode_file(path)?;
    tracing::info!(
        rate = spec.rate,
        channels = spec.channels,
        samples = data.len(),
        "decoded"
    );
    let pa = capsulad::audio::pulse::PulseSimple::open(cfg, spec, "capplay")?;
    // Stream in chunks to keep memory latency low.
    let frame = spec.channels as usize;
    let chunk_frames = 8192;
    let mut pos = 0usize;
    while pos < data.len() {
        let end = (pos + chunk_frames * frame).min(data.len());
        let chunk = capsulad::audio::pcm::PcmChunk {
            spec,
            data: data[pos..end].to_vec(),
        };
        pa.write_chunk(&chunk)?;
        pos = end;
    }
    pa.drain()?;
    Ok(())
}

fn to_i16(bytes: &[u8]) -> Vec<i16> {
    bytes
        .chunks_exact(2)
        .map(|c| i16::from_le_bytes([c[0], c[1]]))
        .collect()
}
