//! `capsulad touchctl` — touch/mic diagnostics (spec 11.6).

use std::sync::mpsc::{TryRecvError, channel};

use crate::config::Config;
use crate::touch::device::play_file_with_axes;
use crate::touch::{TouchStreamEvent, discover};

#[derive(clap::Parser)]
#[command(
    name = "capsulad touchctl",
    about = "Touch panel and mic switch diagnostics"
)]
struct Args {
    /// Human-readable output instead of JSON Lines.
    #[arg(long)]
    human: bool,
    /// Stop after N events.
    #[arg(long)]
    count: Option<usize>,
    /// Show device discovery details.
    #[arg(long)]
    debug: bool,
    /// Mic switch device only.
    #[arg(long)]
    mic_only: bool,
    /// Replay a raw input_event recording (24-byte LE records).
    #[arg(long)]
    file: Option<String>,
}

pub(crate) fn run(argv: Vec<std::ffi::OsString>) -> i32 {
    crate::tools::install_exit_on_signal();
    crate::tools::run_with_config(argv, "warn", "touchctl", "touchctl: ", run_cmd)
}

fn run_cmd(cfg: &Config, args: Args) -> crate::error::CapResult<()> {
    let disc = discover(&cfg.input_dir)?;
    if args.debug {
        for (path, name) in &disc.scanned {
            println!("scanned: {} ({name})", path.display());
        }
        for c in &disc.candidates {
            println!(
                "candidate: {} {} -> {:?}",
                c.path.display(),
                c.reason,
                c.kind
            );
        }
        match (&disc.touch, &disc.mic) {
            (Some(t), Some(m)) => {
                println!("selected touch: {} ({})", t.path.display(), t.name);
                println!("selected mic: {} ({})", m.path.display(), m.name);
            }
            _ => println!(
                "selection incomplete: touch={} mic={}",
                disc.touch.is_some(),
                disc.mic.is_some()
            ),
        }
        if let Some(t) = &disc.touch
            && let Some(a) = t.axes
        {
            println!(
                "axes raw: x {}..{} y {}..{}",
                a.x_min, a.x_max, a.y_min, a.y_max
            );
            let s = a.swapped();
            println!(
                "axes swapped: x {}..{} y {}..{}",
                s.x_min, s.x_max, s.y_min, s.y_max
            );
        }
    }

    let (tx, rx) = channel();
    let path = args.file.clone();
    let replay = path.is_some();
    if let Some(file) = path {
        let axes = disc.touch.as_ref().and_then(|t| t.axes);
        let n = play_file_with_axes(cfg, std::path::Path::new(&file), axes, &tx)?;
        if args.debug {
            println!("replayed {n} raw records");
        }
    } else {
        let touch = disc.touch.filter(|_| !args.mic_only);
        if touch.is_none() && !args.mic_only {
            eprintln!("touchctl: no touch device found (hy46)");
            std::process::exit(3);
        }
        if let Some(t) = touch {
            crate::touch::device::spawn_touch_reader(
                t,
                cfg.clone(),
                tx.clone(),
                std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            );
        }
        if let Some(m) = disc.mic {
            crate::touch::device::spawn_mic_reader(
                m,
                tx.clone(),
                std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            );
        }
    }

    let mut seen = 0usize;
    let limit = args.count.unwrap_or(usize::MAX);
    while seen < limit {
        // File playback has no live producer: drain the queued events and
        // exit instead of blocking until the live-input timeout.
        let ev = if replay {
            match rx.try_recv() {
                Ok(ev) => ev,
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
            }
        } else {
            rx.recv_timeout(std::time::Duration::from_secs(600))
                .map_err(|_| crate::error::CapError::Evdev("input timeout".into()))?
        };
        match ev {
            TouchStreamEvent::Gesture(g) => {
                if args.human {
                    println!("{}", crate::cli::gesture_human(&g));
                } else {
                    println!("{}", crate::cli::gesture_json(&g));
                }
                seen += 1;
            }
            TouchStreamEvent::Mic(m) => {
                if args.human {
                    // Readable states (user request 2026-11-21): "mic state=on".
                    let s = match m.state {
                        crate::touch::MicState::On => "on",
                        crate::touch::MicState::Off => "off",
                    };
                    println!("mic state={s}");
                } else {
                    println!("{}", crate::cli::mic_json(&m));
                }
                seen += 1;
            }
            TouchStreamEvent::DeviceLost(what) => {
                eprintln!("device lost: {what}");
                break;
            }
        }
    }
    Ok(())
}
