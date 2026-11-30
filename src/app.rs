//! Multicall entry point: `capsulad` runs the daemon; `capsulad <tool>` and
//! `argv[0]` symlinks run the diagnostic tools.
//!
//! [`run`] is the only public entry point of the library. Everything below it
//! is an implementation detail and carries no API-stability guarantee.

use std::ffi::OsString;

use clap::Parser;

use crate::config::Config;

/// Dispatch by `argv[0]` (symlink) or by the first argument (subcommand).
pub fn run(argv: Vec<OsString>) -> i32 {
    let prog = basename(argv.first().map(|s| s.as_os_str()).unwrap_or_default());
    if crate::tools::TOOLS.contains(&prog.as_str()) {
        return crate::tools::dispatch(&prog, argv);
    }
    if argv.len() > 1 {
        let sub = argv[1].to_string_lossy().into_owned();
        if crate::tools::TOOLS.contains(&sub.as_str()) {
            let mut tool_argv = Vec::with_capacity(argv.len() - 1);
            tool_argv.push(OsString::from(&sub));
            tool_argv.extend(argv.into_iter().skip(2));
            return crate::tools::dispatch(&sub, tool_argv);
        }
    }
    daemon_run(argv)
}

fn basename(arg: &std::ffi::OsStr) -> String {
    std::path::Path::new(arg)
        .file_name()
        .unwrap_or(arg)
        .to_string_lossy()
        .into_owned()
}

#[derive(Parser)]
#[command(name = "capsulad", about = "Capsula local control daemon")]
struct DaemonArgs {
    /// Probe subsystems and exit.
    #[arg(long)]
    check: bool,
    /// Print the effective configuration and exit.
    #[arg(long)]
    dump_config: bool,
    /// Print version and exit.
    #[arg(long)]
    version: bool,
}

/// `capsulad` daemon mode (spec 17.6). No self-daemonization: the init script
/// backgrounds the process itself.
fn daemon_run(argv: Vec<OsString>) -> i32 {
    let args = DaemonArgs::parse_from(argv);
    if args.version {
        println!("capsulad {}", env!("CARGO_PKG_VERSION"));
        return 0;
    }
    crate::logging::init("info");
    let cfg = match Config::load() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("capsulad: config error: {e}");
            return 2;
        }
    };
    if args.dump_config {
        print!("{cfg}");
        return 0;
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    runtime.block_on(async move {
        if args.check {
            if let Err(e) = crate::daemon::orchestrator::check(&cfg).await {
                eprintln!("capsulad: check failed: {e}");
                return 1;
            }
            return 0;
        }
        match crate::daemon::orchestrator::Orchestrator::new(cfg).await {
            Ok(orch) => match orch.run().await {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("capsulad: {e}");
                    1
                }
            },
            Err(e) => {
                eprintln!("capsulad: init failed: {e}");
                1
            }
        }
    })
}
