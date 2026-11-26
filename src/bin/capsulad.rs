//! `capsulad` — the daemon (spec 17.6). No self-daemonization: the init
//! script backgrounds the process itself.

use clap::Parser;

use capsulad::config::Config;

#[derive(Parser)]
#[command(name = "capsulad", about = "Capsula local control daemon")]
struct Args {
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

fn main() {
    let args = Args::parse();
    if args.version {
        println!("capsulad {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    capsulad::logging::init("info");
    let cfg = match Config::load() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("capsulad: config error: {e}");
            std::process::exit(2);
        }
    };
    if args.dump_config {
        print!("{cfg}");
        return;
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    let code = runtime.block_on(async move {
        if args.check {
            if let Err(e) = capsulad::daemon::orchestrator::check(&cfg).await {
                eprintln!("capsulad: check failed: {e}");
                return 1;
            }
            return 0;
        }
        match capsulad::daemon::orchestrator::Orchestrator::new(cfg).await {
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
    });
    std::process::exit(code);
}
