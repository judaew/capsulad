//! `capsulad ledctl` — LED diagnostics (spec 17.1).

use std::path::PathBuf;
use std::time::Duration;

use capsulad::cli;
use capsulad::config::Config;
use capsulad::led::{Leds, als::AmbientLight};

#[derive(clap::Parser)]
#[command(name = "capsulad ledctl", about = "Capsula LED diagnostics")]
struct Args {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(clap::Subcommand)]
enum Cmd {
    /// Show LED subsystem status.
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Turn all physical channels off.
    Off,
    /// Raw physical channel write (0..38, 0..255).
    Channel { channel: u8, value: u8 },
    /// Set all 12 ring segments.
    Ring { color: String },
    /// Set one ring segment (0..11).
    Segment { index: u8, color: String },
    /// Set the top indicator.
    Top { color: String },
    /// Set all 13 groups.
    All { color: String },
    /// Ring progress indicator (0..100, optional color).
    Progress { pct: u8, color: Option<String> },
    /// Physical channel test, then logical RGB test.
    Test,
    /// Ambient light sensor (BH1750 via IIO sysfs).
    Light {
        /// Print only the raw IIO counter (one value per line).
        #[arg(long, conflicts_with = "json")]
        raw: bool,
        /// Poll continuously; optional interval in ms (default 1000).
        #[arg(long, value_name = "MS", num_args = 0..=1, default_missing_value = "1000")]
        watch: Option<u64>,
        /// Explicit IIO device directory instead of BH1750 auto-discovery.
        #[arg(long, value_name = "PATH")]
        device: Option<PathBuf>,
        /// Emit one JSON object per sample.
        #[arg(long)]
        json: bool,
    },
}

pub fn run(argv: Vec<std::ffi::OsString>) -> i32 {
    let args: Args = clap::Parser::parse_from(argv);
    capsulad::logging::init("info");
    install_signal_exit();
    let cfg = match Config::load() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("config error: {e}");
            return 2;
        }
    };
    if let Err(e) = run_cmd(&cfg, args) {
        eprintln!("ledctl: {e}");
        return 1;
    }
    0
}

/// Ctrl-C / SIGTERM must stop `ledctl light --watch` immediately. As with
/// `touchctl` (device report 2026-11-21), the shell on the column can hand us
/// an inherited `SIG_IGN` for SIGINT, so the default action is not enough.
/// No global state needs flushing; `_exit` is async-signal-safe.
extern "C" fn on_signal(_sig: libc::c_int) {
    // 130 = 128 + SIGINT, mirrors shell convention.
    unsafe { libc::_exit(130) };
}

fn install_signal_exit() {
    unsafe {
        libc::signal(libc::SIGINT, on_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, on_signal as *const () as libc::sighandler_t);
    }
}

fn run_cmd(cfg: &Config, args: Args) -> capsulad::error::CapResult<()> {
    let leds = Leds::from_config(cfg)?;
    match args.cmd {
        Cmd::Status { json } => {
            if json {
                println!(
                    r#"{{"backend": "{}", "dry_run": {}, "gamma_disabled": {}, "map": "vendor"}}"#,
                    if cfg.led_dry { "dry-run" } else { "sysfs" },
                    cfg.led_dry,
                    cfg.gamma_disabled,
                );
            } else {
                println!("backend: {}", leds.describe());
                println!("dry-run: {}", cfg.led_dry);
                println!("gamma disabled: {}", cfg.gamma_disabled);
                println!("sysfs root: {}", cfg.led_sysfs.display());
            }
        }
        Cmd::Off => leds.off()?,
        Cmd::Channel { channel, value } => {
            if channel > 38 {
                return Err(capsulad::error::CapError::Led(format!(
                    "channel {channel} out of 0..38"
                )));
            }
            leds.set_channel(channel as usize, value)?;
        }
        Cmd::Ring { color } => leds.set_ring(cli::parse_cli_color(&color)?)?,
        Cmd::Segment { index, color } => {
            if index > 11 {
                return Err(capsulad::error::CapError::Led(format!(
                    "segment {index} out of 0..11"
                )));
            }
            leds.set_group(index as usize, cli::parse_cli_color(&color)?)?;
        }
        Cmd::Top { color } => leds.set_top(cli::parse_cli_color(&color)?)?,
        Cmd::All { color } => leds.set_all(cli::parse_cli_color(&color)?)?,
        Cmd::Progress { pct, color } => {
            let c = match color {
                Some(c) => cli::parse_cli_color(&c)?,
                None => capsulad::led::render::WHITE,
            };
            leds.progress(pct as f64, c)?;
        }
        Cmd::Test => leds.test(40)?,
        Cmd::Light {
            raw,
            watch,
            device,
            json,
        } => {
            if watch == Some(0) {
                return Err(capsulad::error::CapError::Other(
                    "light --watch: interval must be > 0 ms".into(),
                ));
            }
            let sensor = match device {
                Some(path) => AmbientLight::open(&path)?,
                None => AmbientLight::discover()?,
            };
            loop {
                let raw_value = sensor.read_raw()?;
                if raw {
                    println!("{raw_value}");
                } else if json {
                    println!(
                        "{}",
                        serde_json::json!({
                            "sensor": sensor.name(),
                            "device": sensor.device().display().to_string(),
                            "raw": raw_value,
                            "scale": sensor.scale(),
                            "lux": sensor.lux_from_raw(raw_value),
                        })
                    );
                } else {
                    print!(
                        "sensor: {}  device: {}  raw: {}  scale: {}  lux: {:.2}",
                        sensor.name(),
                        sensor.device().display(),
                        raw_value,
                        sensor.scale(),
                        sensor.lux_from_raw(raw_value),
                    );
                    if let Some(ms) = sensor.integration_time()? {
                        print!("  integration_time: {ms}");
                    }
                    println!();
                }
                match watch {
                    Some(ms) => std::thread::sleep(Duration::from_millis(ms)),
                    None => break,
                }
            }
        }
    }
    Ok(())
}
