//! `capsulad animctl` — stock animation diagnostics (spec 10.6/17.2).
//!
//! Device-test conveniences (2026-11-20):
//! - `--led` works on `seek`/`frame` too, not only `play`;
//! - a bare asset name (`animctl play volume`) resolves inside
//!   `<asset_dir>/led/<name>.json`;
//! - after a non-loop `--led` play the LEDs are turned off (vendor behavior,
//!   device-constants.md, "Animations and sounds"), and SIGINT/SIGTERM cancels cleanly with LEDs off.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use capsulad::anim::model::format_color;
use capsulad::anim::parser::parse_file;
use capsulad::anim::player::play_blocking;
use capsulad::anim::timeline::seek_index;
use capsulad::config::Config;
use capsulad::led::Leds;

#[derive(clap::Parser)]
#[command(name = "capsulad animctl", about = "Stock LED animation diagnostics")]
struct Args {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(clap::Subcommand)]
enum Cmd {
    /// List stock animations in the asset dir.
    List {
        #[arg(long)]
        json: bool,
    },
    /// Parse one file and print its timeline info.
    Info { file: String },
    /// Print the frame at a timeline percentage (0..100), no timers.
    /// `--led` renders that single frame on the LEDs instead.
    Seek {
        #[arg(long)]
        led: bool,
        file: String,
        pct: f64,
    },
    /// Print one frame by index. `--led` renders it on the LEDs.
    Frame {
        #[arg(long)]
        led: bool,
        file: String,
        index: usize,
    },
    /// Play the animation (JSON Lines unless --led).
    Play {
        #[arg(long)]
        led: bool,
        #[arg(long)]
        r#loop: bool,
        file: String,
    },
}

/// Resolve `volume` / `volume.json` / `BT_waiting` against the stock asset
/// dir; absolute/relative paths are used as-is.
fn resolve_anim(cfg: &Config, file: &str) -> PathBuf {
    let p = Path::new(file);
    if p.is_file() || file.contains('/') {
        return p.to_path_buf();
    }
    let dir = cfg.asset_dir.join("led");
    let with_ext = if file.ends_with(".json") {
        file.to_string()
    } else {
        format!("{file}.json")
    };
    let candidate = dir.join(&with_ext);
    if candidate.is_file() {
        return candidate;
    }
    // Fall back to the original name (lets the parser produce a good error).
    dir.join(file)
}

static SIG_CANCEL: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_: libc::c_int) {
    SIG_CANCEL.store(true, Ordering::SeqCst);
}

fn install_signal_handlers() {
    let handler: libc::sighandler_t = on_signal as *const () as libc::sighandler_t;
    unsafe {
        libc::signal(libc::SIGINT, handler);
        libc::signal(libc::SIGTERM, handler);
    }
}

pub fn run(argv: Vec<std::ffi::OsString>) -> i32 {
    let args: Args = clap::Parser::parse_from(argv);
    capsulad::logging::init("warn");
    let cfg = match Config::load() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("animctl: config error: {e}");
            return 2;
        }
    };
    if let Err(e) = run_cmd(&cfg, args) {
        eprintln!("animctl: {e}");
        return 1;
    }
    0
}

fn run_cmd(cfg: &Config, args: Args) -> capsulad::error::CapResult<()> {
    install_signal_handlers();
    match args.cmd {
        Cmd::List { json } => {
            let dir = cfg.asset_dir.join("led");
            let mut names: Vec<String> = std::fs::read_dir(&dir)?
                .flatten()
                .filter(|e| e.path().extension().map(|x| x == "json").unwrap_or(false))
                .filter_map(|e| e.file_name().into_string().ok())
                .collect();
            names.sort();
            if json {
                println!(
                    "{}",
                    serde_json::to_string(&names).map_err(capsulad::error::CapError::other)?
                );
            } else {
                for n in names {
                    println!("{n}");
                }
            }
        }
        Cmd::Info { file } => {
            let anim = parse_file(&resolve_anim(cfg, &file))?;
            println!(
                r#"{{"event":"start","name":"{}","frames":{},"duration":{:.4}}}"#,
                anim.name,
                anim.frames.len(),
                anim.duration_secs()
            );
        }
        Cmd::Seek { led, file, pct } => {
            let anim = parse_file(&resolve_anim(cfg, &file))?;
            let idx = seek_index(&anim, pct);
            if led {
                let leds = Arc::new(Leds::from_config(cfg)?);
                leds.set_frame(&anim.frames[idx].colors)?;
                return Ok(());
            }
            print_frame(&anim, idx)?;
        }
        Cmd::Frame { led, file, index } => {
            let anim = parse_file(&resolve_anim(cfg, &file))?;
            if led {
                if index >= anim.frames.len() {
                    return Err(capsulad::error::CapError::InvalidAsset(
                        anim.name.clone(),
                        format!("frame {index} out of range (0..{})", anim.frames.len()),
                    ));
                }
                let leds = Arc::new(Leds::from_config(cfg)?);
                leds.set_frame(&anim.frames[index].colors)?;
                return Ok(());
            }
            print_frame(&anim, index)?;
        }
        Cmd::Play { led, r#loop, file } => {
            let anim = parse_file(&resolve_anim(cfg, &file))?;
            let total = anim.duration_secs();
            if led {
                // Real LED playback; must not run alongside capsulad without
                // an ownership protocol (spec 10.6).
                let leds = Arc::new(Leds::from_config(cfg)?);
                let cancel: capsulad::anim::player::CancelToken = Default::default();
                let cancel_watcher = cancel.clone();
                let handle = play_blocking(anim, leds.clone(), r#loop, cancel.clone(), None);
                // SIGINT/SIGTERM -> cancel token -> prompt exit (spec 10.4).
                std::thread::spawn(move || {
                    while !SIG_CANCEL.load(Ordering::SeqCst) && !cancel_watcher.is_cancelled() {
                        std::thread::sleep(std::time::Duration::from_millis(50));
                    }
                    cancel_watcher.cancel();
                });
                let _ = handle.join();
                // play_sync turns LEDs off on a natural finish (vendor
                // behavior #6); make sure Ctrl-C also leaves them dark.
                let _ = leds.off();
            } else {
                println!(
                    r#"{{"event":"start","name":"{}","frames":{},"duration":{total:.4}}}"#,
                    anim.name,
                    anim.frames.len()
                );
                for (i, frame) in anim.frames.iter().enumerate() {
                    let colors: Vec<String> =
                        frame.colors.iter().map(|c| format_color(*c)).collect();
                    println!(
                        r#"{{"event":"frame","index":{i},"seconds":{:.4},"colors":{}}}"#,
                        frame.start.as_secs_f64(),
                        serde_json::to_string(&colors).map_err(capsulad::error::CapError::other)?
                    );
                }
                println!(r#"{{"event":"end"}}"#);
            }
        }
    }
    Ok(())
}

fn print_frame(
    anim: &capsulad::anim::model::Animation,
    index: usize,
) -> capsulad::error::CapResult<()> {
    let Some(frame) = anim.frames.get(index) else {
        return Err(capsulad::error::CapError::InvalidAsset(
            anim.name.clone(),
            format!("frame {index} out of range (0..{})", anim.frames.len()),
        ));
    };
    let colors: Vec<String> = frame.colors.iter().map(|c| format_color(*c)).collect();
    println!(
        r#"{{"event":"frame","index":{index},"seconds":{:.4},"colors":{}}}"#,
        frame.start.as_secs_f64(),
        serde_json::to_string(&colors).map_err(capsulad::error::CapError::other)?
    );
    Ok(())
}
